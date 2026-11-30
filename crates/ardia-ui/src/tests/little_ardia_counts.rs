use std::sync::Arc;

use ardia_state::Action;
use ardia_state::TabId;
use ardia_state::windows::WindowKind;
use gpui::{TestAppContext, WindowHandle};

use crate::little_ardia::LittleArdiaWindowView;
use crate::mock::MockUiHost;
use crate::{OpenWindowTarget, UiHost, open_little_ardia_window};

struct Sharing {
    dir: std::path::PathBuf,
    on: Option<ardia_telemetry::consent::Consent>,
    _scope: ardia_telemetry::scope::Entered,
}

impl Drop for Sharing {
    fn drop(&mut self) {
        ardia_telemetry::client::stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sharing_on(tag: &str) -> Sharing {
    let scope = ardia_telemetry::scope::isolated();
    let dir = std::env::temp_dir().join(format!("ardia-ui-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("telemetry.json"),
        serde_json::json!({"version": 2, "sharing": true, "installId": "11111111-2222-4333-8444-555555555559", "decidedAt": 1, "askDoneAt": 1, "epoch": tag}).to_string(),
    )
    .expect("doc");
    let _ = ardia_telemetry::client::start(ardia_telemetry::Config {
        data_dir: dir.clone(),
        info: ardia_telemetry::AppInfo {
            isolated: true,
            ..ardia_telemetry::AppInfo::default()
        },
        url: None,
        poster: None,
        continuing: true,
        launch_props: serde_json::Map::new(),
    });
    let on = ardia_telemetry::consent_now();
    assert!(on.is_some(), "sharing is on for this test");
    Sharing {
        dir,
        on,
        _scope: scope,
    }
}

fn taken(sharing: &Sharing) -> impl Fn(&str) -> u64 {
    let counts = ardia_telemetry::counts::take(sharing.on.as_ref());
    move |field| {
        counts
            .get(field)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    }
}

fn little_ardia(
    cx: &mut TestAppContext,
    host: &Arc<MockUiHost>,
    page_view: bool,
) -> (WindowHandle<LittleArdiaWindowView>, TabId) {
    cx.update(crate::bind_global_keybindings);
    let id = host
        .open_window(WindowKind::LittleArdia, Some("https://news.example/story"))
        .expect("a little window");
    let tab = host
        .store()
        .snapshot()
        .active_tab(id.as_str())
        .map(|tab| tab.id.clone())
        .expect("a tab");
    if page_view {
        host.set_native_views(
            tab.clone(),
            Some(ardia_engine::NativeViewHandle(
                std::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
            )),
            None,
        );
    }
    let shared: Arc<dyn UiHost> = host.clone();
    let handle = cx
        .update(|cx| {
            open_little_ardia_window(
                shared,
                OpenWindowTarget {
                    window_id: id,
                    ..OpenWindowTarget::default()
                },
                cx,
            )
        })
        .expect("little ardia opens")
        .downcast::<LittleArdiaWindowView>()
        .expect("a little ardia window");
    handle
        .update(cx, |_, window, _| window.activate_window())
        .expect("open");
    cx.run_until_parked();
    (handle, tab)
}

#[gpui::test]
fn escape_with_nothing_focused_counts_an_unfocused_close(cx: &mut TestAppContext) {
    let sharing = sharing_on("little-escape-unfocused");
    let host = MockUiHost::fresh();
    let (handle, _) = little_ardia(cx, &host, false);
    let _ = ardia_telemetry::counts::take(sharing.on.as_ref());
    cx.simulate_keystrokes(handle.into(), "escape");
    cx.run_until_parked();
    let field = taken(&sharing);
    assert_eq!(field("little_ardia_escape_closes_unfocused"), 1);
    assert_eq!(field("little_ardia_escape_closes"), 0);
    assert_eq!(field("little_ardia_escape_closes_blank"), 0);
}

#[gpui::test]
fn escape_from_the_page_counts_a_page_close(cx: &mut TestAppContext) {
    let sharing = sharing_on("little-escape-page");
    let host = MockUiHost::fresh();
    let (handle, tab) = little_ardia(cx, &host, true);
    cx.simulate_keystrokes(handle.into(), "cmd-l");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle.into(), "escape");
    cx.run_until_parked();
    let page_focused = handle
        .update(cx, |view, window, cx| {
            view.page_focus_handle(&tab, cx)
                .is_some_and(|handle| handle.is_focused(window))
        })
        .expect("open");
    assert!(
        page_focused,
        "closing the bar hands the keyboard to the page"
    );
    let _ = ardia_telemetry::counts::take(sharing.on.as_ref());
    cx.simulate_keystrokes(handle.into(), "escape");
    cx.run_until_parked();
    let field = taken(&sharing);
    assert_eq!(field("little_ardia_escape_closes"), 1);
    assert_eq!(field("little_ardia_escape_closes_unfocused"), 0);
}

#[gpui::test]
fn a_little_ardia_fitted_below_its_saved_size_is_counted(cx: &mut TestAppContext) {
    let sharing = sharing_on("little-fit-below-saved");
    let host = MockUiHost::fresh();
    let _ = little_ardia(cx, &host, false);
    assert_eq!(
        taken(&sharing)("little_ardia_fits_below_saved_size"),
        0,
        "the default size fits the screen"
    );
    host.store()
        .dispatch(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new()
                .set("littleArdiaSize", serde_json::json!([5000, 640])),
            from_sync: false,
        })
        .expect("saved size");
    let _ = little_ardia(cx, &host, false);
    assert_eq!(taken(&sharing)("little_ardia_fits_below_saved_size"), 1);
}

#[gpui::test]
fn a_press_on_the_bar_leaves_keyboard_focus_on_the_page(cx: &mut TestAppContext) {
    let host = MockUiHost::fresh();
    let (handle, tab) = little_ardia(cx, &host, true);
    cx.simulate_keystrokes(handle.into(), "cmd-l");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle.into(), "escape");
    cx.run_until_parked();
    let page_focused = |cx: &mut TestAppContext| {
        handle
            .update(cx, |view, window, cx| {
                view.page_focus_handle(&tab, cx)
                    .is_some_and(|handle| handle.is_focused(window))
            })
            .expect("open")
    };
    assert!(page_focused(cx), "the page holds the keys before the press");
    let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let bar = visual
        .debug_bounds("little-ardia-bar")
        .expect("the bar is drawn");
    let address = visual
        .debug_bounds("little-ardia-address")
        .expect("the address is drawn");
    let at = gpui::point(address.center().x, bar.origin.y + gpui::px(2.));
    visual.simulate_mouse_down(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
    visual.simulate_mouse_up(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
    visual.run_until_parked();
    assert!(
        page_focused(cx),
        "a press on Little Ardia's bar keeps page keys and full screen requests working"
    );
}
