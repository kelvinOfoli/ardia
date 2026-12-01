use ardia_state::windows::Popover;
use gpui::{TestAppContext, VisualTestContext, point, px};

use super::support::Browser;
use super::usage_sharing::sharing_on;
use crate::msg::Msg;

fn send(browser: &Browser, cx: &mut TestAppContext, msg: Msg) {
    browser
        .handle
        .update(cx, |view, window, cx| view.handle(msg, window, cx))
        .expect("the window is open");
    cx.run_until_parked();
}

fn press_far_corner(browser: &Browser, cx: &mut TestAppContext) {
    browser.redraw(cx);
    let size = browser
        .handle
        .update(cx, |_, window, _| window.viewport_size())
        .expect("the window is open");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(
        point(size.width - px(12.), size.height - px(12.)),
        gpui::Modifiers::none(),
    );
    visual.run_until_parked();
}

fn popover(browser: &Browser) -> Option<Popover> {
    browser
        .state()
        .window(browser.window.as_str())
        .and_then(|w| w.chrome.popover.clone())
}

#[gpui::test]
fn a_press_outside_site_controls_closes_it_and_is_counted(cx: &mut TestAppContext) {
    let sharing = sharing_on("popover-press-closes");
    let browser = Browser::open(cx);
    send(&browser, cx, Msg::TogglePopover(Popover::SiteControls));
    assert_eq!(popover(&browser), Some(Popover::SiteControls));
    let _ = sharing.taken();
    press_far_corner(&browser, cx);
    assert_eq!(popover(&browser), None);
    assert_eq!(sharing.take_one("popover_press_closes"), 1);

    send(&browser, cx, Msg::TogglePopover(Popover::Downloads));
    assert_eq!(popover(&browser), Some(Popover::Downloads));
    let _ = sharing.taken();
    press_far_corner(&browser, cx);
    assert_eq!(popover(&browser), None);
    assert_eq!(sharing.take_one("popover_press_closes"), 0);
}

#[gpui::test]
fn show_history_asks_the_history_page_to_focus_its_search_once(cx: &mut TestAppContext) {
    let sharing = sharing_on("history-search-focus");
    let browser = Browser::open(cx);
    let _ = sharing.taken();
    send(&browser, cx, Msg::command("showHistory"));
    browser.redraw(cx);
    let fields = sharing.taken();
    let count = |name| super::usage_sharing::Sharing::count_of(&fields, name);
    assert_eq!(count("history_search_focus_requests"), 1);
    assert_eq!(count("history_search_focused"), 1);
    browser.redraw(cx);
    assert_eq!(sharing.take_one("history_search_focused"), 0);
}

#[gpui::test]
fn a_loading_page_keeps_the_stop_breathing_clock_running(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.new_tab(cx, "https://slow.test/");
    browser.act(
        cx,
        ardia_state::Action::UpdatePage {
            tab,
            update: ardia_state::actions::PageUpdate {
                loading: Some(true),
                ..Default::default()
            },
        },
    );
    browser.redraw(cx);
    assert!(browser.bounds(cx, "toolbar-reload").is_some());
    crate::content::stop_breathing::drop_stop_breathing();
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    browser.redraw(cx);
    assert!(crate::content::stop_breathing::take_stop_breathing_s() >= 1);
}

#[cfg(target_os = "macos")]
fn open_switcher(browser: &Browser, cx: &mut TestAppContext, tabs: usize) {
    browser.act(
        cx,
        ardia_state::Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("tabSwitcherOrder", "inOrder"),
            from_sync: false,
        },
    );
    for i in 0..tabs {
        browser.new_tab(cx, &format!("https://site{i}.example/"));
    }
    browser.keys(cx, "ctrl-tab");
    std::thread::sleep(
        crate::sidebar::tab_switcher::SHOW_AFTER + std::time::Duration::from_millis(20),
    );
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_some(),
        "the switcher shows"
    );
}

#[cfg(target_os = "macos")]
fn press_first_card(browser: &Browser, cx: &mut TestAppContext) {
    let panel = browser
        .bounds(cx, "tab-switcher")
        .expect("the switcher shows");
    let pad = px(crate::sidebar::tab_switcher::PAD);
    let at = point(
        panel.origin.x + pad + px(crate::sidebar::tab_switcher::CARD / 2.),
        panel.origin.y + pad + px(30.),
    );
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(at, gpui::Modifiers::none());
    visual.run_until_parked();
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn an_overflowing_switcher_counts_its_open_once_and_each_pick(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-overflow");
    let browser = Browser::open(cx);
    open_switcher(&browser, cx, 14);
    browser.redraw(cx);
    let opened = sharing.taken();
    assert_eq!(
        super::usage_sharing::Sharing::count_of(&opened, "tab_switcher_overflow_opens"),
        1
    );
    press_first_card(&browser, cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "the pick closes it"
    );
    assert_eq!(sharing.take_one("tab_switcher_overflow_clicks"), 1);
}

#[gpui::test]
#[cfg(target_os = "macos")]
fn a_switcher_that_fits_counts_no_overflow(cx: &mut TestAppContext) {
    let sharing = sharing_on("switcher-fits");
    let browser = Browser::open(cx);
    open_switcher(&browser, cx, 2);
    let opened = sharing.taken();
    assert_eq!(
        super::usage_sharing::Sharing::count_of(&opened, "tab_switcher_overflow_opens"),
        0
    );
    press_first_card(&browser, cx);
    assert_eq!(sharing.take_one("tab_switcher_overflow_clicks"), 0);
}
