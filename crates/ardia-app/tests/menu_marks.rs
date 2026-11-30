use std::sync::Arc;

use ardia_app::{AppCoordinator, CoordinatorConfig};
use ardia_engine::{BrowserEngine, MockBrowserEngine};
use ardia_state::actions::{Action, NewTab};
use ardia_state::ids::IdGen;
use ardia_state::model::TabPin;
use ardia_state::persistence::session::{LoadOptions, SessionData};
use ardia_state::settings::SettingsPatch;
use ardia_state::windows::WindowKind;
use ardia_state::{BrowserState, BrowserStore, ProfileId, TabId, WindowId};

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
            IdGen::with_launch("menu-marks"),
        ));
        let engine: Arc<dyn BrowserEngine> = Arc::new(MockBrowserEngine::started());
        let app = AppCoordinator::new(store, engine, CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        let harness = Harness { app };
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

    fn state(&self) -> Arc<BrowserState> {
        self.app.store().snapshot()
    }

    fn mains(&self) -> Vec<WindowId> {
        let state = self.state();
        state
            .window_order
            .iter()
            .filter(|id| {
                state
                    .window(id.as_str())
                    .is_some_and(|w| w.kind == WindowKind::Main)
            })
            .cloned()
            .collect()
    }

    fn window(&self) -> WindowId {
        self.mains()[0].clone()
    }

    fn settings(&self, patch: SettingsPatch) {
        self.app
            .dispatch_action(Action::UpdateSettings {
                patch,
                from_sync: false,
            })
            .unwrap();
        self.pump();
    }

    fn open(&self, url: &str) -> TabId {
        let tab = self
            .app
            .dispatch_action(Action::NewTab {
                window: self.window(),
                tab: NewTab {
                    url: Some(url.into()),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        self.app
            .dispatch_action(Action::ActivateTab { tab: tab.clone() })
            .unwrap();
        self.pump();
        tab
    }
}

#[test]
fn settings_choices_and_toggles_are_checked_in_the_menu() {
    let h = Harness::new();
    let marks = h.app.menu_marks(&h.state());
    assert!(marks.is_checked("setAppearance", Some("auto")));
    assert!(!marks.is_checked("setAppearance", Some("dark")));
    assert!(marks.is_checked("setTabLayout", Some("sidebarLeft")));
    assert!(marks.is_checked("toggleTabLayout", None));
    assert!(marks.is_checked("setBookmarksBar", Some("never")));
    assert!(!marks.is_checked("toggleMinimalism", None));
    assert!(!marks.is_checked("toggleSidebar", None));

    h.settings(
        SettingsPatch::new()
            .set("appearance", "dark")
            .set("minimalismMode", true)
            .set("showFullUrl", true)
            .set("bookmarksBar", "always")
            .set("sidebarSide", "right"),
    );
    let marks = h.app.menu_marks(&h.state());
    assert!(marks.is_checked("setAppearance", Some("dark")));
    assert!(!marks.is_checked("setAppearance", Some("auto")));
    assert!(marks.is_checked("toggleMinimalism", None));
    assert!(marks.is_checked("toggleFullUrl", None));
    assert!(marks.is_checked("setBookmarksBar", Some("always")));
    assert!(marks.is_checked("setTabLayout", Some("sidebarRight")));
    assert!(!marks.is_checked("setTabLayout", Some("sidebarLeft")));

    h.settings(SettingsPatch::new().set("tabLayout", "top"));
    let marks = h.app.menu_marks(&h.state());
    assert!(marks.is_checked("setTabLayout", Some("top")));
    assert!(!marks.is_checked("toggleTabLayout", None));
    assert!(marks.is_disabled("toggleAddressBar", None));
}

#[test]
fn page_and_window_commands_grey_out_where_they_cannot_run() {
    let h = Harness::new();
    assert!(!h.app.command_enabled("mergeAllWindows", None));
    assert!(!h.app.command_enabled("focusNextPane", None));
    assert!(!h.app.command_enabled("moveSplitPaneLeft", None));
    assert!(!h.app.command_enabled("stop", None));
    assert!(!h.app.command_enabled("togglePinnedFold", None));

    let empty = h
        .app
        .dispatch_action(Action::NewTab {
            window: h.window(),
            tab: NewTab::default(),
        })
        .unwrap()
        .tab
        .unwrap();
    h.app
        .dispatch_action(Action::ActivateTab { tab: empty })
        .unwrap();
    h.pump();
    assert!(!h.app.command_enabled("reload", None));
    assert!(!h.app.command_enabled("copyUrl", None));
    assert!(!h.app.command_enabled("hideElement", None));

    let page = h.open("https://example.com/");
    assert!(h.app.command_enabled("reload", None));
    assert!(h.app.command_enabled("copyUrl", None));
    assert!(h.app.command_enabled("hideElement", None));
    let profile = h.state().tab(page.as_str()).unwrap().profile_id.to_string();
    assert!(
        !h.app
            .command_enabled("moveTabToProfile", Some(profile.as_str()))
    );

    h.open("ardia://history");
    assert!(!h.app.command_enabled("reload", None));
    assert!(h.app.command_enabled("copyUrl", None));

    h.settings(SettingsPatch::new().set("showBookmarks", false));
    assert!(!h.app.command_enabled("bookmarkPage", None));
    assert!(!h.app.command_enabled("manageBookmarks", None));
}

#[test]
fn titles_follow_the_active_tab() {
    let h = Harness::new();
    let tab = h.open("https://pinned.example/");
    let marks = h.app.menu_marks(&h.state());
    assert_eq!(marks.title("togglePin", None), None);
    assert_eq!(
        marks.title("togglePinnedRow", None),
        Some("Move to Pinned in Personal")
    );

    h.app
        .dispatch_action(Action::SetPin {
            tab,
            pin: Some(TabPin::Row),
        })
        .unwrap();
    h.pump();
    let marks = h.app.menu_marks(&h.state());
    assert_eq!(marks.title("togglePin", None), Some("Unpin"));
    assert_eq!(
        marks.title("togglePin", Some("tile")),
        Some("Move to Top Apps")
    );
    assert_eq!(
        marks.title("togglePinnedRow", None),
        Some("Move out of Pinned")
    );
    assert!(h.app.command_enabled("togglePinnedFold", None));

    let bookmarks = h.state().bookmarks_of(&ProfileId::new("default")).cloned();
    if bookmarks.is_some() {
        h.app
            .dispatch_action(Action::AddBookmark {
                profile: ProfileId::new("default"),
                parent: None,
                title: "Pinned".into(),
                url: "https://pinned.example/".into(),
            })
            .unwrap();
        h.pump();
        let marks = h.app.menu_marks(&h.state());
        assert_eq!(marks.title("bookmarkPage", None), Some("Edit Bookmark…"));
    }
}

#[cfg(target_os = "macos")]
mod bar {
    use super::*;
    use ardia_app::menu_bridge::native;
    use ardia_engine::macos::menu::{MenuBar, MenuItem};

    fn find<'a>(
        items: &'a [MenuItem],
        command: &str,
        arg: Option<&str>,
    ) -> Option<&'a ardia_engine::macos::menu::CommandItem> {
        items.iter().find_map(|item| match item {
            MenuItem::Command(c) if c.command == command && c.arg.as_deref() == arg => Some(c),
            MenuItem::Submenu(menu) => find(&menu.items, command, arg),
            _ => None,
        })
    }

    fn built(h: &Harness) -> MenuBar {
        let state = h.state();
        let context = native::menu_context(&state, &h.app.recently_closed());
        let mut bar = native::menu_bar(&context);
        native::apply_marks(&mut bar, &h.app.menu_marks(&state));
        bar
    }

    fn command<'a>(
        bar: &'a MenuBar,
        command: &str,
        arg: Option<&str>,
    ) -> &'a ardia_engine::macos::menu::CommandItem {
        bar.menus
            .iter()
            .find_map(|menu| find(&menu.items, command, arg))
            .unwrap_or_else(|| panic!("{command} is in the menu bar"))
    }

    #[test]
    fn the_built_bar_carries_checks_disabled_items_and_titles() {
        let h = Harness::new();
        h.settings(SettingsPatch::new().set("minimalismMode", true));
        let bar = built(&h);
        assert!(command(&bar, "toggleMinimalism", None).checked);
        assert!(command(&bar, "setAppearance", Some("auto")).checked);
        assert!(!command(&bar, "setAppearance", Some("dark")).checked);
        assert!(!command(&bar, "mergeAllWindows", None).enabled);
        assert!(command(&bar, "togglePinnedFold", None).hidden);
        assert_eq!(
            command(&bar, "togglePinnedRow", None).title,
            "Move to Pinned in Personal"
        );
    }

    #[test]
    fn move_to_window_lists_only_the_other_windows() {
        let h = Harness::new();
        let first = h.window();
        h.app
            .dispatch_action(Action::OpenWindow {
                kind: WindowKind::Main,
                profile: None,
                url: None,
                frame: None,
            })
            .unwrap();
        h.pump();
        let state = h.state();
        let focused = ardia_app::menu_bridge::focused_window(&state).unwrap();
        let context = native::menu_context(&state, &[]);
        assert_eq!(context.windows.len(), 1);
        assert!(
            context
                .windows
                .iter()
                .all(|entry| entry.id != focused.to_string())
        );
        assert!(context.windows.iter().all(|entry| !entry.current));
        assert!(context.windows[0].title.starts_with("Personal — "));
        assert!(h.mains().contains(&first));
    }

    #[test]
    fn closed_groups_get_their_own_history_section() {
        let h = Harness::new();
        let a = h.open("https://a.example/");
        let b = h.open("https://b.example/");
        let group = h
            .app
            .dispatch_action(Action::CreateGroup {
                tabs: vec![a, b],
                name: "Trip".into(),
            })
            .unwrap()
            .group
            .unwrap();
        h.pump();
        let name = h
            .state()
            .groups
            .get(&group)
            .map(|g| g.name.clone())
            .expect("the group");
        let expected = format!("{name} (2 Tabs)");
        h.app.store().dispatch(Action::CloseGroup { group }).unwrap();
        h.pump();
        let state = h.state();
        let context = native::menu_context(&state, &h.app.recently_closed());
        assert_eq!(
            context
                .recently_closed_groups
                .iter()
                .map(|entry| entry.title.as_str())
                .collect::<Vec<_>>(),
            [expected.as_str()]
        );
        let bar = native::menu_bar(&context);
        let entry = &context.recently_closed_groups[0];
        assert_eq!(
            command(&bar, "restoreClosed", Some(entry.id.as_str())).title,
            expected
        );
        h.app
            .run_command("restoreClosed", Some(entry.id.as_str()))
            .unwrap();
        h.pump();
        assert!(h.state().groups.values().any(|g| g.name == name));
    }

    #[test]
    fn hidden_bookmarks_hide_the_bookmarks_menu_and_its_items() {
        let h = Harness::new();
        let shown = native::menu_bar(&native::menu_context(&h.state(), &[]));
        let bookmarks = shown.menus.iter().find(|m| m.title == "Bookmarks").unwrap();
        assert!(!bookmarks.hidden);
        assert!(
            bookmarks.items.iter().any(
                |item| matches!(item, MenuItem::Submenu(menu) if menu.title == "Bookmarks Bar")
            )
        );
        assert!(bookmarks.items.iter().any(
            |item| matches!(item, MenuItem::Submenu(menu) if menu.title == "Other Bookmarks")
        ));

        h.settings(SettingsPatch::new().set("showBookmarks", false));
        let hidden = native::menu_bar(&native::menu_context(&h.state(), &[]));
        assert!(
            hidden
                .menus
                .iter()
                .find(|m| m.title == "Bookmarks")
                .unwrap()
                .hidden
        );
        let tabs = hidden.menus.iter().find(|m| m.title == "Tabs").unwrap();
        assert!(find(&tabs.items, "bookmarkPage", None).is_none());
    }

    #[test]
    fn show_onboarding_is_only_in_debug_builds() {
        let h = Harness::new();
        let context = native::menu_context(&h.state(), &[]);
        assert_eq!(context.show_onboarding, cfg!(debug_assertions));
    }
}
