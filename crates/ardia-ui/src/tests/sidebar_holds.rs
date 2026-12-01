use std::time::{Duration, Instant};

use ardia_state::Action;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

use super::support::Browser;
use super::usage_sharing::sharing_on;
use crate::host_data::ExtensionItem;
use crate::sidebar::{row_look, scroll_hold};

fn setting(browser: &Browser, cx: &mut TestAppContext, key: &str, value: &str) {
    browser.act(
        cx,
        Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set(key, value),
            from_sync: false,
        },
    );
}

fn point_at(browser: &Browser, cx: &mut TestAppContext, selector: &'static str) {
    let at = browser
        .bounds(cx, selector)
        .unwrap_or_else(|| panic!("{selector} is on screen"))
        .center();
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_move(at, None, Modifiers::none());
    visual.run_until_parked();
    browser.redraw(cx);
}

#[gpui::test]
fn a_row_entered_while_the_list_scrolls_takes_the_hover_once_it_is_still(cx: &mut TestAppContext) {
    let sharing = sharing_on("scroll-held-hover");
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://held.example/");
    browser.new_tab(cx, "https://other.example/");
    browser.redraw(cx);
    let row: &'static str = Box::leak(format!("tab-row:{tab}").into_boxed_str());
    let window = browser.window.as_str().to_owned();
    scroll_hold::note_scrolled(&window, Instant::now());
    let _ = sharing.taken();
    point_at(&browser, cx, row);
    assert!(
        !row_look::is_hovered(&window, tab.as_str()),
        "no hover while the list moves"
    );
    assert_eq!(sharing.take_one("sidebar_scroll_held_hovers"), 1);
    let settle = scroll_hold::ROWS_SETTLE + Duration::from_millis(30);
    std::thread::sleep(settle);
    cx.executor().advance_clock(settle);
    cx.run_until_parked();
    browser.redraw(cx);
    assert!(
        row_look::is_hovered(&window, tab.as_str()),
        "the held row takes the hover once still"
    );
    assert_eq!(sharing.take_one("sidebar_scroll_held_hovers"), 0);
    let card = Duration::from_millis(ardia_theme::motion::HOVER_CARD_DELAY_MS + 50);
    cx.executor().advance_clock(card);
    cx.run_until_parked();
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-hover-card").is_some(),
        "resting on the row after the hold opens its card"
    );
}

#[gpui::test]
fn a_still_list_hovers_at_once(cx: &mut TestAppContext) {
    let sharing = sharing_on("scroll-still-hover");
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://still.example/");
    browser.new_tab(cx, "https://other.example/");
    browser.redraw(cx);
    let row: &'static str = Box::leak(format!("tab-row:{tab}").into_boxed_str());
    let _ = sharing.taken();
    point_at(&browser, cx, row);
    assert!(row_look::is_hovered(browser.window.as_str(), tab.as_str()));
    assert_eq!(sharing.take_one("sidebar_scroll_held_hovers"), 0);
}

fn pinned(id: &str) -> ExtensionItem {
    ExtensionItem {
        id: id.into(),
        name: id.into(),
        enabled: true,
        pinned: true,
        pinned_index: Some(0),
        has_action: true,
        ..ExtensionItem::default()
    }
}

#[gpui::test]
fn the_empty_tabs_sidebar_field_shows_pinned_extensions_and_counts_presses(
    cx: &mut TestAppContext,
) {
    let sharing = sharing_on("empty-field-extensions");
    let browser = Browser::open_with(cx, |host| host.set_extensions(vec![pinned("fixture")]));
    setting(&browser, cx, "addressBar", "sidebar");
    browser.new_tab(cx, "");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "sidebar-field-extensions").is_none(),
        "hover mode hides them until the field is pointed at"
    );
    point_at(&browser, cx, "arc-address");
    assert!(browser.bounds(cx, "sidebar-field-extensions").is_some());
    let _ = sharing.taken();
    browser.click(cx, "sidebar-field-extensions");
    assert_eq!(sharing.take_one("empty_tab_sidebar_extension_presses"), 1);
}

#[gpui::test]
fn a_pages_sidebar_field_shows_them_too_without_counting_empty_tab_presses(
    cx: &mut TestAppContext,
) {
    let sharing = sharing_on("page-field-extensions");
    let browser = Browser::open_with(cx, |host| host.set_extensions(vec![pinned("fixture")]));
    setting(&browser, cx, "addressBar", "sidebar");
    setting(&browser, cx, "addressBarButtons", "always");
    browser.redraw(cx);
    assert!(browser.bounds(cx, "sidebar-field-extensions").is_some());
    let _ = sharing.taken();
    browser.click(cx, "sidebar-field-extensions");
    assert_eq!(sharing.take_one("empty_tab_sidebar_extension_presses"), 0);
}
