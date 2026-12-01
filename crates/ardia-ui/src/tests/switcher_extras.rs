#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Modifiers, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, point, px,
};

use super::support::Browser;
use super::usage_sharing::sharing_on;
use crate::sidebar::tab_switcher;

fn setting(browser: &Browser, cx: &mut TestAppContext, key: &str, value: &str) {
    browser.act(
        cx,
        ardia_state::Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set(key, value),
            from_sync: false,
        },
    );
}

fn tabs(browser: &Browser, cx: &mut TestAppContext, count: usize) -> Vec<ardia_state::TabId> {
    setting(browser, cx, "tabSwitcherOrder", "inOrder");
    setting(browser, cx, "tabSwitcherView", "thumbnails");
    (0..count)
        .map(|i| browser.new_tab(cx, &format!("https://site{i}.example/")))
        .collect()
}

fn show(browser: &Browser, cx: &mut TestAppContext) {
    browser.keys(cx, "ctrl-tab");
    std::thread::sleep(tab_switcher::SHOW_AFTER + Duration::from_millis(20));
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_some(),
        "the switcher shows"
    );
}

fn open_now(browser: &Browser) -> Option<tab_switcher::Switcher> {
    tab_switcher::peek(browser.window.as_str())
}

fn picture() -> Arc<gpui::RenderImage> {
    Arc::new(gpui::RenderImage::new([image::Frame::new(
        image::RgbaImage::new(4, 3),
    )]))
}

fn wheel(browser: &Browser, cx: &mut TestAppContext, dx: f32, dy: f32) {
    let panel = browser
        .bounds(cx, "tab-switcher")
        .expect("the switcher shows");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_event(ScrollEvent {
        position: panel.center(),
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        ..ScrollEvent::default()
    });
    visual.run_until_parked();
    browser.redraw(cx);
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn the_wheel_scrolls_an_overflowing_row_and_counts_once(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-wheel");
    let browser = Browser::open(cx);
    tabs(&browser, cx, 14);
    show(&browser, cx);
    let before = open_now(&browser).expect("open").offset;
    let _ = sharing.taken();
    wheel(&browser, cx, -120.0, 0.0);
    let after = open_now(&browser).expect("open").offset;
    assert!(after > before, "{before} -> {after}");
    wheel(&browser, cx, 0.0, -80.0);
    let further = open_now(&browser).expect("open").offset;
    assert!(
        further > after,
        "a plain mouse wheel moves the row too: {after} -> {further}"
    );
    assert_eq!(sharing.take_one("tab_switcher_wheel_scrolls"), 1);
    browser.redraw(cx);
    assert_eq!(
        open_now(&browser).expect("open").offset,
        further,
        "a redraw keeps the wheel's place"
    );
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn a_switcher_that_fits_does_not_scroll(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-wheel-fits");
    let browser = Browser::open(cx);
    tabs(&browser, cx, 2);
    show(&browser, cx);
    let _ = sharing.taken();
    wheel(&browser, cx, -120.0, 0.0);
    assert_eq!(open_now(&browser).expect("open").offset, 0.0);
    assert_eq!(sharing.take_one("tab_switcher_wheel_scrolls"), 0);
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn the_close_key_closes_the_focused_row_not_the_active_tab(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-close-row");
    let browser = Browser::open(cx);
    tabs(&browser, cx, 3);
    let active = browser.active();
    show(&browser, cx);
    let focused = {
        let open = open_now(&browser).expect("open");
        open.ids[open.index].clone()
    };
    assert_ne!(focused, active);
    let count = browser.tab_count();
    let _ = sharing.taken();
    browser.keys(cx, "cmd-w");
    browser.redraw(cx);
    assert_eq!(browser.tab_count(), count - 1);
    assert!(
        browser.state().tab(focused.as_str()).is_none(),
        "the focused row closed"
    );
    assert_eq!(browser.active(), active, "the active tab stays");
    assert!(
        tab_switcher::is_open(browser.window.as_str()),
        "the switcher stays up"
    );
    assert_eq!(sharing.take_one("tab_switcher_row_closes"), 1);

    browser.keys(cx, "cmd-w");
    assert_eq!(
        browser.tab_count(),
        count - 1,
        "a held key closes no second row"
    );
    tab_switcher::close_key_up(browser.window.as_str());
    browser.keys(cx, "ctrl-w");
    browser.redraw(cx);
    assert_eq!(
        browser.tab_count(),
        count - 2,
        "a fresh press closes the next one"
    );
    assert_eq!(sharing.take_one("tab_switcher_row_closes"), 1);
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn letting_go_of_the_keys_under_a_menu_commits_when_the_menu_closes(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-menu-release");
    let browser = Browser::open(cx);
    tabs(&browser, cx, 2);
    let active = browser.active();
    show(&browser, cx);
    let _ = sharing.taken();
    browser.host.close_menu(false);
    cx.run_until_parked();
    assert!(
        tab_switcher::is_open(browser.window.as_str()),
        "keys still held: it stays"
    );
    browser.host.close_menu(true);
    cx.run_until_parked();
    assert!(!tab_switcher::is_open(browser.window.as_str()));
    assert_ne!(browser.active(), active, "the focused tab was picked");
    assert_eq!(sharing.take_one("tab_switcher_menu_releases"), 1);
}

#[gpui::test]
fn a_switcher_opened_with_no_keys_held_switches_at_once(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-no-keys");
    let browser = Browser::open(cx);
    tabs(&browser, cx, 2);
    let active = browser.active();
    browser.host.close_menu(true);
    cx.run_until_parked();
    let _ = sharing.taken();
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.run_command("tabSwitcher", window, cx)
        })
        .expect("the window is open");
    cx.run_until_parked();
    assert!(!tab_switcher::is_open(browser.window.as_str()));
    assert_ne!(browser.active(), active);
    assert_eq!(sharing.take_one("tab_switcher_menu_releases"), 0);
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn cards_show_page_pictures_and_count_ones_that_come_late(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-pictures");
    let browser = Browser::open(cx);
    let opened = tabs(&browser, cx, 3);
    browser.host.set_tab_picture(&opened[0], picture());
    cx.run_until_parked();
    show(&browser, cx);
    assert!(
        browser
            .host
            .remembered_pictures()
            .contains(&browser.active()),
        "opening the switcher takes the current page's picture"
    );
    let _ = sharing.taken();
    browser.redraw(cx);
    assert_eq!(sharing.take_one("tab_switcher_pictures_late"), 0);
    browser.host.set_tab_picture(&opened[1], picture());
    cx.run_until_parked();
    browser.redraw(cx);
    assert_eq!(sharing.take_one("tab_switcher_pictures_late"), 1);
    browser.host.set_tab_picture(&opened[1], picture());
    cx.run_until_parked();
    browser.redraw(cx);
    assert_eq!(
        sharing.take_one("tab_switcher_pictures_late"),
        0,
        "once per card"
    );
}

#[gpui::test]
fn a_tab_kept_in_front_for_a_moment_gets_its_picture_taken(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://settled.example/");
    browser.redraw(cx);
    assert!(!browser.host.remembered_pictures().contains(&tab));
    cx.executor()
        .advance_clock(tab_switcher::PICTURE_SETTLE + Duration::from_millis(50));
    cx.run_until_parked();
    assert!(browser.host.remembered_pictures().contains(&tab));
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn the_arrow_keys_move_the_focus_like_the_old_switcher(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    tabs(&browser, cx, 3);
    show(&browser, cx);
    let start = open_now(&browser).expect("open").index;
    let count = open_now(&browser).expect("open").ids.len();
    browser.keys(cx, "right");
    assert_eq!(open_now(&browser).expect("open").index, (start + 1) % count);
    browser.keys(cx, "left");
    browser.keys(cx, "left");
    assert_eq!(
        open_now(&browser).expect("open").index,
        (start + count - 1) % count
    );
    assert!(
        tab_switcher::is_open(browser.window.as_str()),
        "arrows don't commit"
    );
}

fn loading(browser: &Browser, cx: &mut TestAppContext, tab: &ardia_state::TabId, on: bool) {
    browser.act(
        cx,
        ardia_state::Action::UpdatePage {
            tab: tab.clone(),
            update: ardia_state::actions::PageUpdate {
                loading: Some(on),
                ..Default::default()
            },
        },
    );
    browser.redraw(cx);
}

#[gpui::test]
fn a_loading_page_gets_its_picture_once_it_has_loaded(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://slow.example/");
    loading(&browser, cx, &tab, true);
    cx.executor()
        .advance_clock(tab_switcher::PICTURE_SETTLE + Duration::from_millis(50));
    cx.run_until_parked();
    assert!(
        !browser.host.remembered_pictures().contains(&tab),
        "no picture while it loads"
    );
    loading(&browser, cx, &tab, false);
    cx.executor()
        .advance_clock(tab_switcher::PICTURE_SETTLE + Duration::from_millis(50));
    cx.run_until_parked();
    assert!(browser.host.remembered_pictures().contains(&tab));
}
