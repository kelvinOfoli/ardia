use std::time::Duration;

use ardia_state::{Action, PageUpdate, TabId};
use gpui::{AppContext as _, Focusable as _, TestAppContext, VisualTestContext};

use super::support::Browser;
use crate::window::browser_window::PAGE_FOCUS_RESTORE_WINDOW;

const FRAME: Duration = Duration::from_micros(16_667);

fn frames(browser: &Browser, cx: &mut TestAppContext, count: usize) {
    for _ in 0..count {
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

fn shown_page(cx: &mut TestAppContext) -> (Browser, TabId) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://video.test/watch");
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
    frames(&browser, cx, 12);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "the shown page starts with keyboard focus"
    );
    (browser, tab)
}

fn empty_sidebar(browser: &Browser, cx: &mut TestAppContext) -> gpui::Point<gpui::Pixels> {
    browser
        .bounds(cx, "sidebar-empty")
        .expect("the sidebar has empty space below its rows")
        .center()
}

fn press(
    browser: &Browser,
    cx: &mut TestAppContext,
    at: gpui::Point<gpui::Pixels>,
    button: gpui::MouseButton,
) {
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(at, button, gpui::Modifiers::none());
    visual.simulate_mouse_up(at, button, gpui::Modifiers::none());
    visual.run_until_parked();
}

fn press_empty_sidebar(browser: &Browser, cx: &mut TestAppContext) {
    let at = empty_sidebar(browser, cx);
    press(browser, cx, at, gpui::MouseButton::Middle);
}

fn request_full_screen_as_chromium_admits_it(
    browser: &Browser,
    cx: &mut TestAppContext,
    tab: &TabId,
) -> bool {
    if !page_holds_focus(browser, cx, tab) {
        return false;
    }
    browser.act(
        cx,
        Action::UpdatePage {
            tab: tab.clone(),
            update: PageUpdate {
                fullscreen: Some(true),
                ..PageUpdate::default()
            },
        },
    );
    browser.redraw(cx);
    frames(browser, cx, 4);
    true
}

fn window_full(browser: &Browser, cx: &mut TestAppContext) -> bool {
    browser
        .handle
        .update(cx, |_, window, _| window.is_fullscreen())
        .expect("open")
}

#[gpui::test]
fn a_press_on_empty_sidebar_space_leaves_keyboard_focus_on_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    press_empty_sidebar(&browser, cx);
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "a press on chrome that takes no keys must not take focus from the page"
    );
}

#[gpui::test]
fn the_page_keeps_focus_while_a_press_on_empty_sidebar_space_is_held(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    let at = empty_sidebar(&browser, cx);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "the press itself must not blur the page, even for a moment"
    );
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_up(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
}

#[gpui::test]
fn the_page_keeps_focus_through_a_sidebar_menu(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    let at = empty_sidebar(&browser, cx);
    press(&browser, cx, at, gpui::MouseButton::Right);
    browser.keys(cx, "escape");
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "opening and closing a sidebar menu leaves the page its keyboard"
    );
}

#[gpui::test]
fn a_press_on_chrome_leaves_a_focused_field_alone(cx: &mut TestAppContext) {
    let (browser, _) = shown_page(cx);
    let find = browser
        .handle
        .update(cx, |view, window, cx| {
            let handle = view.find_input.focus_handle(cx);
            window.focus(&handle, cx);
            handle
        })
        .expect("open");
    press_empty_sidebar(&browser, cx);
    let kept = browser
        .handle
        .update(cx, |_, window, _| find.is_focused(window))
        .expect("open");
    assert!(
        kept,
        "a press on chrome that takes no keys keeps the field's caret"
    );
}

#[gpui::test]
fn page_full_screen_after_a_sidebar_press_takes_the_window(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    press_empty_sidebar(&browser, cx);
    frames(&browser, cx, 4);
    assert!(
        request_full_screen_as_chromium_admits_it(&browser, cx, &tab),
        "Chromium refuses element full screen unless the page's view has focus"
    );
    assert!(
        window_full(&browser, cx),
        "the admitted request takes the window into full screen"
    );
}

#[gpui::test]
fn focus_that_lands_on_the_window_goes_back_to_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    browser
        .handle
        .update(cx, |view, window, cx| window.focus(&view.focus, cx))
        .expect("open");
    frames(&browser, cx, 4);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "the window's own focus stands for the page"
    );
}

#[gpui::test]
fn escape_returns_focus_to_the_page(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    browser
        .handle
        .update(cx, |view, window, cx| {
            window.focus(&view.focus, cx);
            view.dismiss(window, cx);
        })
        .expect("open");
    frames(&browser, cx, 4);
    assert!(page_holds_focus(&browser, cx, &tab));
}

fn bookmarks_bar_shown(browser: &Browser, cx: &mut TestAppContext) -> bool {
    browser
        .bounds(cx, "bookmarks-bar")
        .is_some_and(|bar| bar.size.height > gpui::px(0.0))
}

#[gpui::test]
fn the_bookmarks_bar_stays_in_window_full_screen_and_hides_for_a_full_screen_page(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    browser.act(
        cx,
        Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new()
                .set("addressBar", "toolbar")
                .set("bookmarksBar", "always"),
            from_sync: false,
        },
    );
    let tab = browser.new_tab(cx, "https://shown.test/");
    let profile = browser
        .state()
        .window(browser.window.as_str())
        .expect("window")
        .profile_id
        .clone();
    crate::pages::bookmarks::edits::add_url_to_bar(
        crate::UiHost::store(&*browser.host),
        &profile,
        "Alpha",
        "https://alpha.example/",
    )
    .expect("a bar bookmark");
    browser.redraw(cx);
    assert!(bookmarks_bar_shown(&browser, cx), "the bar is on");
    browser
        .handle
        .update(cx, |_, window, _| window.toggle_fullscreen())
        .expect("open");
    browser.redraw(cx);
    frames(&browser, cx, 4);
    assert!(window_full(&browser, cx), "the window went full screen");
    assert!(
        bookmarks_bar_shown(&browser, cx),
        "macOS full screen keeps the bookmarks bar, as the old app did"
    );
    browser.act(
        cx,
        Action::UpdatePage {
            tab,
            update: PageUpdate {
                fullscreen: Some(true),
                ..PageUpdate::default()
            },
        },
    );
    browser.redraw(cx);
    frames(&browser, cx, 4);
    assert!(
        !bookmarks_bar_shown(&browser, cx),
        "a full-screen page covers the bar"
    );
}

#[gpui::test]
fn closing_a_peek_gives_its_source_page_the_keyboard_back(cx: &mut TestAppContext) {
    let (browser, tab) = shown_page(cx);
    browser.act(
        cx,
        Action::OpenPeek {
            window: browser.window.clone(),
            url: "https://peek.example".into(),
            source: Some(tab.clone()),
        },
    );
    assert!(browser.bounds(cx, "peek-overlay").is_some());
    browser
        .handle
        .update(cx, |view, window, cx| window.focus(&view.focus, cx))
        .expect("open");
    browser.keys(cx, "escape");
    browser.settle_peek(cx);
    frames(&browser, cx, 6);
    assert!(
        page_holds_focus(&browser, cx, &tab),
        "the source page takes the keyboard back when its peek closes"
    );
}
