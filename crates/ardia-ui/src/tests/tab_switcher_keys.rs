use gpui::{TestAppContext, VisualTestContext, point, px};

use crate::tests::support::Browser;

fn browser_with_tabs(cx: &mut TestAppContext) -> Browser {
    let browser = Browser::open(cx);
    browser.act(
        cx,
        ardia_state::Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("tabSwitcherOrder", "inOrder"),
            from_sync: false,
        },
    );
    for i in 0..3 {
        browser.new_tab(cx, &format!("https://site{i}.example/"));
    }
    browser
}

fn open(browser: &Browser, cx: &mut TestAppContext) {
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

fn picked_after(cx: &mut TestAppContext, keys: &str) -> ardia_state::TabId {
    let browser = browser_with_tabs(cx);
    open(&browser, cx);
    if !keys.is_empty() {
        browser.keys(cx, keys);
    }
    browser.keys(cx, "enter");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "Return picks and closes"
    );
    browser.active()
}

#[gpui::test]
fn the_arrow_keys_move_the_open_switchers_pick(cx: &mut TestAppContext) {
    let first = picked_after(cx, "");
    let moved = picked_after(cx, "right");
    assert_ne!(first, moved, "→ moves the pick before Return takes it");
    let back = picked_after(cx, "right left");
    assert_eq!(first, back, "← moves it back");
}

#[gpui::test]
fn escape_or_a_click_outside_closes_the_switcher_without_switching(cx: &mut TestAppContext) {
    let browser = browser_with_tabs(cx);
    let before = browser.active();
    open(&browser, cx);
    browser.keys(cx, "escape");
    browser.redraw(cx);
    assert!(browser.bounds(cx, "tab-switcher").is_none());
    assert_eq!(browser.active(), before);

    open(&browser, cx);
    let panel = browser.bounds(cx, "tab-switcher").expect("the switcher");
    let outside = point(panel.origin.x, panel.origin.y - px(40.));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(outside, gpui::Modifiers::none());
    visual.run_until_parked();
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "a click outside the panel closes it"
    );
    assert_eq!(browser.active(), before);
}

#[gpui::test]
fn releasing_control_takes_the_pick_wherever_the_keyboard_is(cx: &mut TestAppContext) {
    let browser = browser_with_tabs(cx);
    let before = browser.active();
    open(&browser, cx);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_modifiers_change(gpui::Modifiers {
        control: true,
        ..gpui::Modifiers::none()
    });
    visual.run_until_parked();
    assert!(
        browser.bounds(cx, "tab-switcher").is_some(),
        "the switcher stays while ⌃ is held"
    );
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_modifiers_change(gpui::Modifiers::none());
    visual.run_until_parked();
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "releasing ⌃ takes the pick and closes the switcher"
    );
    assert_ne!(browser.active(), before, "the picked tab is shown");
}

fn bind_switcher(browser: &Browser, cx: &mut TestAppContext, forward: &str, backward: &str) {
    for (id, glyphs) in [
        ("tabSwitcher:forward", forward),
        ("tabSwitcher:backward", backward),
    ] {
        browser.act(
            cx,
            ardia_state::Action::SetShortcut {
                id: id.into(),
                shortcut: ardia_state::shortcuts::Shortcut::parse_glyphs(glyphs),
            },
        );
    }
    browser.redraw(cx);
}

fn option_held(visual: &mut VisualTestContext, held: bool) {
    visual.simulate_modifiers_change(gpui::Modifiers {
        alt: held,
        ..gpui::Modifiers::none()
    });
    visual.run_until_parked();
}

#[gpui::test]
fn a_switcher_bound_to_option_stays_up_while_option_is_held_and_commits_on_release(
    cx: &mut TestAppContext,
) {
    let browser = browser_with_tabs(cx);
    bind_switcher(&browser, cx, "⌥›", "⌥⇧›");
    let before = browser.active();
    let window = browser.window.as_str();

    browser.keys(cx, "alt-›");
    assert!(
        crate::sidebar::tab_switcher::is_open(window),
        "⌥› opens the switcher"
    );
    let first = crate::sidebar::tab_switcher::peek(window)
        .expect("open")
        .index;

    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    option_held(&mut visual, true);
    assert!(
        crate::sidebar::tab_switcher::is_open(window),
        "the switcher stays while ⌥ is held"
    );

    browser.keys(cx, "alt-›");
    let second = crate::sidebar::tab_switcher::peek(window)
        .expect("still open")
        .index;
    assert_ne!(first, second, "a second ⌥› steps to the next tab");
    assert_eq!(
        browser.active(),
        before,
        "nothing is picked while ⌥ is held"
    );

    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    option_held(&mut visual, false);
    browser.redraw(cx);
    assert!(
        !crate::sidebar::tab_switcher::is_open(window),
        "releasing ⌥ closes the switcher"
    );
    assert_ne!(browser.active(), before, "and takes the pick");
}

#[gpui::test]
fn a_switcher_bound_to_command_still_commits_when_command_goes_up_with_option_down(
    cx: &mut TestAppContext,
) {
    let browser = browser_with_tabs(cx);
    bind_switcher(&browser, cx, "⌘›", "⌘⇧›");
    let before = browser.active();
    let window = browser.window.as_str();

    browser.keys(cx, "cmd-›");
    assert!(
        crate::sidebar::tab_switcher::is_open(window),
        "⌘› opens the switcher"
    );

    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    option_held(&mut visual, true);
    browser.redraw(cx);
    assert!(
        !crate::sidebar::tab_switcher::is_open(window),
        "⌥ doesn't hold a switcher that ⌘ opened: ⌘ is up, so it commits"
    );
    assert_ne!(browser.active(), before, "and takes the pick");
}

#[gpui::test]
fn with_control_held_escape_cancels_and_return_or_the_arrows_act(cx: &mut TestAppContext) {
    let browser = browser_with_tabs(cx);
    let before = browser.active();
    open(&browser, cx);
    browser.keys(cx, "ctrl-escape");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "⌃Esc cancels while ⌃ is held"
    );
    assert_eq!(browser.active(), before, "⌃Esc doesn't switch");

    open(&browser, cx);
    browser.keys(cx, "ctrl-enter");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "⌃Return takes the pick"
    );
    let first_pick = browser.active();
    assert_ne!(first_pick, before);

    let browser = browser_with_tabs(cx);
    open(&browser, cx);
    browser.keys(cx, "ctrl-right");
    browser.keys(cx, "ctrl-enter");
    let moved = browser.active();
    let browser = browser_with_tabs(cx);
    open(&browser, cx);
    browser.keys(cx, "ctrl-tab");
    browser.keys(cx, "ctrl-enter");
    assert_eq!(browser.active(), moved, "⌃→ moves the pick like ⌃Tab again");
}

fn bar_field_focused(browser: &Browser, cx: &mut TestAppContext) -> bool {
    browser
        .handle
        .update(cx, |view, window, cx| {
            gpui::Focusable::focus_handle(&view.panel.input, cx).is_focused(window)
        })
        .expect("open")
}

#[gpui::test]
fn from_a_focused_field_control_return_commits_and_control_escape_gives_the_field_back(
    cx: &mut TestAppContext,
) {
    let browser = browser_with_tabs(cx);
    let before = browser.active();
    browser.keys(cx, "cmd-l");
    browser.typed(cx, "abc");
    assert!(
        bar_field_focused(&browser, cx),
        "the command bar has the keyboard"
    );
    open(&browser, cx);
    browser.keys(cx, "ctrl-escape");
    browser.redraw(cx);
    assert!(browser.bounds(cx, "tab-switcher").is_none(), "⌃Esc cancels");
    assert_eq!(browser.active(), before, "⌃Esc doesn't switch");
    assert!(
        bar_field_focused(&browser, cx),
        "the field that had the keyboard gets it back"
    );

    open(&browser, cx);
    browser.keys(cx, "ctrl-enter");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "⌃Return takes the pick"
    );
    assert_ne!(browser.active(), before, "the picked tab is shown");
    let navigated = browser
        .state()
        .tabs
        .values()
        .any(|tab| tab.url.contains("abc"));
    assert!(
        !navigated,
        "⌃Return goes to the switcher, not the field's submit"
    );
}

#[gpui::test]
fn a_browser_shortcut_on_control_return_doesnt_beat_the_open_switcher(cx: &mut TestAppContext) {
    let browser = browser_with_tabs(cx);
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-enter",
            crate::keybindings::Dismiss,
            Some(crate::keybindings::BROWSER_CONTEXT),
        )])
    });
    let before = browser.active();
    open(&browser, cx);
    browser.keys(cx, "ctrl-enter");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "⌃Return closes it"
    );
    assert_ne!(
        browser.active(),
        before,
        "⌃Return takes the pick instead of running the shortcut bound to it"
    );
}

#[gpui::test]
fn a_click_before_the_panel_shows_cancels_the_switch(cx: &mut TestAppContext) {
    let browser = browser_with_tabs(cx);
    let before = browser.active();
    browser.keys(cx, "ctrl-tab");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tab-switcher").is_none(),
        "the panel waits before it shows"
    );
    let page = browser.bounds(cx, "page").expect("the page");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_click(page.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_modifiers_change(gpui::Modifiers::none());
    visual.run_until_parked();
    browser.redraw(cx);
    assert_eq!(
        browser.active(),
        before,
        "a click before the panel shows cancels, so releasing ⌃ doesn't switch"
    );
}
