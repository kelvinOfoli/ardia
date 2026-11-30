use std::time::Duration;

use ardia_state::TabId;
use gpui::{AppContext as _, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

use super::support::{Browser, CLICK_REACH};
use crate::window::browser_window::{PAGE_FOCUS_RESTORE_WINDOW, PAGE_FOCUS_RETRY};

const FRAME: Duration = Duration::from_micros(16_667);

fn frames(browser: &Browser, cx: &mut TestAppContext, count: usize) {
    for _ in 0..count {
        std::thread::sleep(FRAME);
        cx.executor().advance_clock(FRAME);
        cx.update_window(browser.handle.into(), |_, window, cx| {
            window.simulate_next_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }
}

fn page_holds_focus(browser: &Browser, cx: &mut TestAppContext, tab: &TabId) -> bool {
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.natives
                .focus_handle(tab, cx)
                .is_some_and(|handle| handle.is_focused(window))
        })
        .expect("the window is open")
}

fn focused_page(cx: &mut TestAppContext) -> (Browser, TabId) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://focus.test/page");
    browser.host.set_native_views(
        tab.clone(),
        Some(ardia_engine::NativeViewHandle(
            std::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
        )),
        None,
    );
    browser.redraw(cx);
    browser.settle_rows(cx);
    std::thread::sleep(PAGE_FOCUS_RESTORE_WINDOW + Duration::from_millis(50));
    let retry = (PAGE_FOCUS_RETRY.as_micros() / FRAME.as_micros()) as usize + 3;
    frames(&browser, cx, retry);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "the active page has keyboard focus before the sidebar is touched"
    );
    (browser, tab)
}

fn press(
    browser: &Browser,
    cx: &mut TestAppContext,
    selector: &'static str,
    below: f32,
    button: MouseButton,
) {
    cx.executor().advance_clock(CLICK_REACH);
    browser.redraw(cx);
    let bounds = browser
        .bounds(cx, selector)
        .unwrap_or_else(|| panic!("{selector} is on screen"));
    let at = point(bounds.center().x, bounds.origin.y + px(below));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(at, button, Modifiers::none());
    visual.simulate_mouse_up(at, button, Modifiers::none());
    visual.run_until_parked();
}

fn row_selector(tab: &TabId) -> &'static str {
    Box::leak(format!("tab-row:{}", tab.as_str()).into_boxed_str())
}

#[gpui::test]
fn a_press_on_empty_sidebar_space_leaves_keyboard_focus_on_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = focused_page(cx);
    press(&browser, cx, "sidebar-empty", 12.0, MouseButton::Middle);
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "a press on empty sidebar space keeps page keys and full screen requests working"
    );
    press(&browser, cx, "sidebar-empty", 12.0, MouseButton::Right);
    browser.keys(cx, "escape");
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "a right press there leaves it on the page too"
    );
}

#[gpui::test]
fn a_press_on_the_selected_row_leaves_keyboard_focus_on_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = focused_page(cx);
    press(&browser, cx, row_selector(&tab), 10.0, MouseButton::Left);
    frames(&browser, cx, 4);
    assert!(page_holds_focus(&browser, cx, &tab));
}

#[gpui::test]
fn the_selected_row_or_escape_gives_focus_back_to_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = focused_page(cx);
    browser
        .handle
        .update(cx, |view, window, cx| window.focus(&view.focus, cx))
        .expect("the window is open");
    assert!(!page_holds_focus(&browser, cx, &tab));
    press(&browser, cx, row_selector(&tab), 10.0, MouseButton::Left);
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "picking the tab that is already selected gives its page the keys again"
    );
    browser
        .handle
        .update(cx, |view, window, cx| window.focus(&view.focus, cx))
        .expect("the window is open");
    browser.keys(cx, "escape");
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "escape with nothing to dismiss gives the page the keys again"
    );
}

#[gpui::test]
fn a_double_click_rename_takes_the_typing(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://rename.test/page");
    browser.redraw(cx);
    browser.settle_rows(cx);
    cx.executor().advance_clock(CLICK_REACH);
    let row = browser
        .bounds(cx, row_selector(&tab))
        .expect("the row is on screen");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    for click_count in 1..=2 {
        visual.simulate_event(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: row.center(),
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        visual.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: row.center(),
            modifiers: Modifiers::none(),
            click_count,
        });
        visual.run_until_parked();
    }
    browser.typed(cx, "Reading");
    browser.keys(cx, "enter");
    let title = browser
        .state()
        .tab(tab.as_str())
        .and_then(|t| t.custom_title.clone());
    assert_eq!(
        title.as_deref(),
        Some("Reading"),
        "the rename field keeps the keys after the press that opened it"
    );
}

#[gpui::test]
fn a_press_away_from_a_rename_commits_it(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://rename.test/away");
    browser.redraw(cx);
    browser.settle_rows(cx);
    cx.executor().advance_clock(CLICK_REACH);
    let row = browser
        .bounds(cx, row_selector(&tab))
        .expect("the row is on screen");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    for click_count in 1..=2 {
        visual.simulate_event(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: row.center(),
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        visual.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: row.center(),
            modifiers: Modifiers::none(),
            click_count,
        });
        visual.run_until_parked();
    }
    browser.typed(cx, "Away");
    frames(&browser, cx, 2);
    press(&browser, cx, "sidebar-empty", 12.0, MouseButton::Middle);
    frames(&browser, cx, 2);
    let title = browser
        .state()
        .tab(tab.as_str())
        .and_then(|t| t.custom_title.clone());
    assert_eq!(
        title.as_deref(),
        Some("Away"),
        "a press outside the rename field commits it, as the old OutsidePressArea did"
    );
    assert!(browser.bounds(cx, "rename-input").is_none());
}
