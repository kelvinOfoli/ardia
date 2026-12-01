use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};

use crate::mock::HostCall;
use crate::site::SitePage;
use crate::site::model::PermissionAsk;
use crate::tests::support::Browser;
use crate::tests::usage_sharing::sharing_on;
use ardia_state::Action;
use ardia_state::windows::Popover;

fn popover(browser: &Browser) -> Option<Popover> {
    browser
        .state()
        .window(browser.window.as_str())
        .and_then(|w| w.chrome.popover.clone())
}

fn open_downloads_as_a_download_does(browser: &Browser, cx: &mut TestAppContext) {
    browser.act(
        cx,
        Action::UpsertDownload {
            download: Box::new(ardia_state::downloads::Download {
                id: ardia_state::DownloadId::new("image-1"),
                url: "https://images.example/1.png".into(),
                filename: "1.png".into(),
                path: "/tmp/1.png".into(),
                state: ardia_state::downloads::DownloadState::Finished,
                paused: false,
                dangerous: None,
                received: 25.0,
                total: 25.0,
                speed: 0.0,
                mime_type: "image/png".into(),
                profile: None,
                off_the_record: None,
                staging: None,
                start_time: None,
                file: None,
                extra: Default::default(),
            }),
        },
    );
    browser.act(
        cx,
        Action::SetPopover {
            window: browser.window.clone(),
            popover: Some(Popover::Downloads),
        },
    );
    browser.redraw(cx);
    assert!(browser.bounds(cx, "downloads-popover").is_some());
}

fn press(browser: &Browser, cx: &mut TestAppContext, at: gpui::Point<gpui::Pixels>) {
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(at, Modifiers::none());
    visual.run_until_parked();
}

#[gpui::test]
fn a_press_on_the_page_goes_through_the_downloads_panel_and_closes_it(cx: &mut TestAppContext) {
    let sharing = sharing_on("downloads-press-page");
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://images.example/");
    let raw = std::ptr::NonNull::<u32>::dangling().as_ptr() as usize;
    browser.host.set_native_views(
        tab,
        Some(ardia_engine::NativeViewHandle(raw as *mut std::ffi::c_void)),
        None,
    );
    open_downloads_as_a_download_does(&browser, cx);
    let page = browser.bounds(cx, "page").expect("the page is laid out");
    assert!(
        cx.hit_test_native_view(browser.handle.into(), page.center())
            .is_some(),
        "the next download button on the page takes the press"
    );
    let _ = sharing.taken();
    press(&browser, cx, page.center());
    assert_eq!(popover(&browser), None);
    assert_eq!(sharing.take_one("downloads_panel_press_closes"), 1);
}

#[gpui::test]
fn a_permission_prompt_answers_on_the_first_press_while_the_downloads_panel_shows(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://images.example/");
    open_downloads_as_a_download_does(&browser, cx);
    browser.host.set_site_page(
        tab,
        Some(SitePage {
            permission: Some(PermissionAsk {
                id: "p1".into(),
                origin: "https://images.example".into(),
                permissions: vec!["multipleDownloads".into()],
            }),
            ..SitePage::default()
        }),
    );
    browser.redraw(cx);
    browser.click(cx, "prompt-allow");
    assert!(browser.host.calls().iter().any(|call| matches!(
        call,
        HostCall::Permission { request, result: ardia_engine::PermissionResult::Accept, .. }
            if request == "p1"
    )));
    assert_eq!(popover(&browser), None);
}

#[gpui::test]
fn the_press_on_the_downloads_button_that_closes_the_panel_does_not_reopen_it(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    open_downloads_as_a_download_does(&browser, cx);
    browser.click(cx, "downloads-button");
    assert_eq!(popover(&browser), None);
    browser.click(cx, "downloads-button");
    assert_eq!(popover(&browser), Some(Popover::Downloads));
    browser.click(cx, "downloads-button");
    assert_eq!(popover(&browser), None);
}

#[gpui::test]
fn a_right_press_that_closed_the_panel_does_not_swallow_the_next_click_on_the_button(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    open_downloads_as_a_download_does(&browser, cx);
    let button = browser
        .bounds(cx, "downloads-button")
        .expect("the Downloads button shows");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(button.center(), MouseButton::Right, Modifiers::none());
    visual.simulate_mouse_up(button.center(), MouseButton::Right, Modifiers::none());
    visual.run_until_parked();
    assert_eq!(popover(&browser), None);
    browser.keys(cx, "escape");
    browser.click(cx, "downloads-button");
    assert_eq!(popover(&browser), Some(Popover::Downloads));
}

#[gpui::test]
fn a_press_on_the_button_that_slid_off_does_not_swallow_the_next_click(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    open_downloads_as_a_download_does(&browser, cx);
    let button = browser
        .bounds(cx, "downloads-button")
        .expect("the Downloads button shows");
    let page = browser.bounds(cx, "page").expect("the page is laid out");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_up(page.center(), MouseButton::Left, Modifiers::none());
    visual.run_until_parked();
    assert_eq!(popover(&browser), None);
    browser.click(cx, "downloads-button");
    assert_eq!(popover(&browser), Some(Popover::Downloads));
}
