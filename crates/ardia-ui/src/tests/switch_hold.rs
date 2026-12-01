use ardia_engine::PageFrame;
use ardia_state::{Action, TabId};
use gpui::{AppContext as _, NativeViewId, TestAppContext};

use super::support::Browser;
use crate::window::switch_hold::SWITCH_HOLD_MAX;

fn handle_of(raw: usize) -> ardia_engine::NativeViewHandle {
    ardia_engine::NativeViewHandle(raw as *mut std::ffi::c_void)
}

fn cold(mark: u64) -> Option<PageFrame> {
    Some(PageFrame {
        mark,
        widget_hidden: true,
    })
}

fn drawn(mark: u64) -> Option<PageFrame> {
    Some(PageFrame {
        mark,
        widget_hidden: false,
    })
}

fn view_id(browser: &Browser, cx: &mut TestAppContext, tab: &TabId) -> NativeViewId {
    browser
        .handle
        .update(cx, |view, window, cx| {
            let me = window.window_handle().window_id();
            view.natives.view_of(tab, me, cx).map(|view| view.id())
        })
        .expect("open")
        .expect("the tab's page is attached")
}

fn painted(browser: &Browser, cx: &mut TestAppContext) -> Vec<(NativeViewId, f32)> {
    cx.update_window(browser.handle.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        window
            .rendered_scene()
            .attached_native_views()
            .map(|view| (view.id, view.opacity))
            .collect()
    })
    .expect("open")
}

fn two_pages(cx: &mut TestAppContext) -> (Browser, TabId, TabId) {
    crate::sidebar::motion_clock::step_by_hand();
    let browser = Browser::open(cx);
    let first = browser.new_tab(cx, "https://first.example/a");
    let second = browser.new_tab(cx, "https://second.example/b");
    browser
        .host
        .set_native_views(first.clone(), Some(handle_of(0x4100_0100)), None);
    browser
        .host
        .set_native_views(second.clone(), Some(handle_of(0x4100_0200)), None);
    browser.act(
        cx,
        Action::ActivateTab {
            tab: second.clone(),
        },
    );
    browser.redraw(cx);
    browser.act(cx, Action::ActivateTab { tab: first.clone() });
    browser.redraw(cx);
    (browser, first, second)
}

#[gpui::test]
fn switching_to_a_cold_page_keeps_the_outgoing_page_up_until_the_new_one_draws(
    cx: &mut TestAppContext,
) {
    let (browser, first, second) = two_pages(cx);
    let first_view = view_id(&browser, cx, &first);
    let second_view = view_id(&browser, cx, &second);
    browser.host.set_page_frame(second.clone(), cold(11));

    browser.act(
        cx,
        Action::ActivateTab {
            tab: second.clone(),
        },
    );
    assert_eq!(
        painted(&browser, cx),
        [(second_view, 0.0), (first_view, 1.0)],
        "the outgoing page stays up over the new one until the new one draws"
    );

    let page = browser.bounds(cx, "page").expect("the page slot");
    let middle = page.center();
    assert_eq!(
        cx.hit_test_native_view(browser.handle.into(), middle),
        None,
        "a click on the held page reaches neither the tab you left nor the hidden new one"
    );

    browser.host.set_page_frame(second.clone(), drawn(11));
    assert_eq!(
        painted(&browser, cx),
        [(second_view, 0.0), (first_view, 1.0)],
        "an unhidden page that hasn't drawn a new frame is still held"
    );

    browser.host.set_page_frame(second.clone(), drawn(12));
    assert_eq!(
        painted(&browser, cx),
        [(second_view, 1.0)],
        "the new page's first frame swaps it in, in the same frame"
    );
    assert_eq!(
        cx.hit_test_native_view(browser.handle.into(), middle),
        Some(second_view),
        "once swapped in, the new page takes clicks"
    );
    crate::sidebar::motion_clock::run_freely();
}

#[gpui::test]
fn a_page_that_never_draws_is_shown_once_the_hold_runs_out(cx: &mut TestAppContext) {
    let (browser, first, second) = two_pages(cx);
    let first_view = view_id(&browser, cx, &first);
    let second_view = view_id(&browser, cx, &second);
    browser.host.set_page_frame(second.clone(), cold(21));
    browser.act(
        cx,
        Action::ActivateTab {
            tab: second.clone(),
        },
    );
    assert_eq!(
        painted(&browser, cx),
        [(second_view, 0.0), (first_view, 1.0)]
    );
    crate::sidebar::motion_clock::advance(SWITCH_HOLD_MAX);
    assert_eq!(painted(&browser, cx), [(second_view, 1.0)]);
    crate::sidebar::motion_clock::run_freely();
}

#[gpui::test]
fn a_page_that_was_already_drawing_is_shown_at_once(cx: &mut TestAppContext) {
    let (browser, _, second) = two_pages(cx);
    let second_view = view_id(&browser, cx, &second);
    browser.host.set_page_frame(second.clone(), drawn(31));
    browser.act(
        cx,
        Action::ActivateTab {
            tab: second.clone(),
        },
    );
    assert_eq!(painted(&browser, cx), [(second_view, 1.0)]);
}

#[gpui::test]
fn a_link_status_bubble_leaves_with_its_tab(cx: &mut TestAppContext) {
    let (browser, first, second) = two_pages(cx);
    browser.host.set_page_overlay(
        first,
        crate::window::page_overlays::PageOverlay {
            status: Some("https://www.youtube.com/watch?v=aqz-KE-bpKQ".into()),
            ..Default::default()
        },
    );
    browser.redraw(cx);
    assert!(browser.bounds(cx, "status-bubble").is_some());
    browser.act(cx, Action::ActivateTab { tab: second });
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "status-bubble").is_none(),
        "the tab you left takes its link status with it"
    );
    crate::sidebar::motion_clock::run_freely();
}
