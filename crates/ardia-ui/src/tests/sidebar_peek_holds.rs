use std::time::Duration;

use ardia_state::windows::Popover;
use ardia_state::{Action, NewTab};
use gpui::TestAppContext;

use super::support::Browser;
use crate::UiHost;
use crate::msg::Msg;

fn peeking(browser: &Browser) -> bool {
    browser
        .state()
        .window(browser.window.as_str())
        .expect("window")
        .chrome
        .sidebar_peeking
}

fn hide_sidebar(browser: &Browser, cx: &mut TestAppContext) {
    browser.keys(cx, "cmd-s");
    browser
        .handle
        .update(cx, |view, _, _| view.dock.snap(0.0))
        .expect("open");
    browser.redraw(cx);
}

fn peek_then_leave(
    browser: &Browser,
    cx: &mut TestAppContext,
    while_out: impl FnOnce(&Browser, &mut TestAppContext),
) {
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.handle(Msg::EdgeHover(false), window, cx);
            view.handle(Msg::EdgeHover(true), window, cx);
        })
        .expect("open");
    cx.run_until_parked();
    assert!(peeking(browser));
    while_out(browser, cx);
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.handle(Msg::EdgeHover(false), window, cx);
        })
        .expect("open");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    browser.redraw(cx);
}

fn settles(browser: &Browser, cx: &mut TestAppContext) {
    browser.redraw(cx);
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    browser.redraw(cx);
}

#[gpui::test]
fn resizing_the_floating_sidebar_past_its_edge_keeps_it_out(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    hide_sidebar(&browser, cx);
    peek_then_leave(&browser, cx, |browser, cx| {
        browser
            .handle
            .update(cx, |view, window, cx| {
                view.handle(Msg::SidebarWidth(420.0), window, cx);
            })
            .expect("open");
        cx.run_until_parked();
    });
    assert!(peeking(&browser), "the peek closed mid-resize");
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.handle(Msg::SidebarResized, window, cx);
        })
        .expect("open");
    settles(&browser, cx);
    assert!(!peeking(&browser));
}

#[gpui::test]
fn the_downloads_popover_keeps_the_floating_sidebar_out(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    hide_sidebar(&browser, cx);
    peek_then_leave(&browser, cx, |browser, cx| {
        browser.act(
            cx,
            Action::SetPopover {
                window: browser.window.clone(),
                popover: Some(Popover::Downloads),
            },
        );
    });
    assert!(peeking(&browser), "the peek closed under Downloads");
    browser.act(
        cx,
        Action::SetPopover {
            window: browser.window.clone(),
            popover: None,
        },
    );
    settles(&browser, cx);
    assert!(!peeking(&browser));
}

#[gpui::test]
fn site_controls_hold_the_peek_only_with_the_address_field_in_the_sidebar(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    browser.act(
        cx,
        Action::SetPopover {
            window: browser.window.clone(),
            popover: Some(Popover::SiteControls),
        },
    );
    assert!(!browser.view(cx, |view| view.peek_holders().popover));
    browser.act(
        cx,
        Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("addressBar", "sidebar"),
            from_sync: false,
        },
    );
    browser.redraw(cx);
    assert!(browser.view(cx, |view| view.peek_holders().popover));
}

#[gpui::test]
fn an_empty_window_floats_the_hidden_sidebar_out_and_holds_it(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    hide_sidebar(&browser, cx);
    assert!(!peeking(&browser));
    let blank = browser
        .host
        .store()
        .dispatch(Action::NewTab {
            window: browser.window.clone(),
            tab: NewTab::default(),
        })
        .expect("a new tab")
        .tab
        .expect("a tab id");
    let first = browser
        .state()
        .view_tabs(browser.window.as_str(), None)
        .iter()
        .find(|t| t.id != blank)
        .map(|t| t.id.clone())
        .expect("the first tab");
    browser.act(
        cx,
        Action::CloseTabs {
            tabs: vec![first],
            last_closes_window: false,
        },
    );
    settles(&browser, cx);
    assert!(
        peeking(&browser),
        "an empty window did not show the sidebar"
    );
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.handle(Msg::EdgeHover(true), window, cx);
            view.handle(Msg::EdgeHover(false), window, cx);
        })
        .expect("open");
    settles(&browser, cx);
    assert!(peeking(&browser), "the empty window's peek closed");
    browser.act(
        cx,
        Action::Navigate {
            tab: blank,
            input: "https://example.com/next".into(),
        },
    );
    settles(&browser, cx);
    assert!(
        !peeking(&browser),
        "the peek stayed after the window got a page"
    );
}

#[gpui::test]
fn the_revealed_sidebar_sits_above_an_open_peek(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let other = browser.active();
    let front = browser.new_tab(cx, "https://under-peek.test/");
    browser.act(cx, Action::ActivateTab { tab: front });
    hide_sidebar(&browser, cx);
    browser.act(
        cx,
        Action::OpenPeek {
            window: browser.window.clone(),
            url: "https://peek-under-sidebar.test".into(),
            source: None,
        },
    );
    browser.open_peek_fully(cx);
    browser
        .handle
        .update(cx, |view, window, cx| {
            view.handle(Msg::EdgeHover(false), window, cx);
            view.handle(Msg::EdgeHover(true), window, cx);
            view.peek.snap(1.0);
        })
        .expect("open");
    browser.redraw(cx);
    assert!(peeking(&browser));
    let row_selector: &'static str = format!("tab-row:{}", other.as_str()).leak();
    let row = browser
        .bounds(cx, row_selector)
        .expect("the other tab's row in the revealed sidebar");
    let overlay = browser.bounds(cx, "peek-overlay").expect("the Peek");
    let inside = gpui::point(row.right() - crate::scale::px(12.), row.center().y);
    assert!(
        overlay.contains(&inside),
        "the row lies over the Peek there: {row:?} {overlay:?}"
    );
    cx.executor().advance_clock(super::support::CLICK_REACH);
    browser.redraw(cx);
    let mut visual = gpui::VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(inside, gpui::Modifiers::none());
    visual.run_until_parked();
    assert_eq!(
        browser
            .state()
            .active_tab(browser.window.as_str())
            .map(|t| t.id.clone()),
        Some(other),
        "a click on the revealed sidebar's row reaches the row, not the Peek under it"
    );
}
