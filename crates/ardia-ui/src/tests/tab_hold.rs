use std::time::Duration;

use ardia_state::{Action, TabId};
use gpui::{Modifiers, MouseButton, Point, TestAppContext, VisualTestContext, point, px};

use super::support::Browser;

fn selector(prefix: &str, id: &str) -> &'static str {
    Box::leak(format!("{prefix}:{id}").into_boxed_str())
}

fn order(browser: &Browser) -> Vec<TabId> {
    browser
        .state()
        .window(browser.window.as_str())
        .map(|w| w.tab_ids.clone())
        .unwrap_or_default()
}

fn at(order: &[TabId], tab: &TabId) -> usize {
    order
        .iter()
        .position(|t| t == tab)
        .unwrap_or_else(|| panic!("{tab:?} is listed in {order:?}"))
}

fn tabs(browser: &Browser, cx: &mut TestAppContext, count: usize) -> Vec<TabId> {
    let tabs = (0..count)
        .map(|i| browser.new_tab(cx, &format!("https://t{i}.test/")))
        .collect();
    browser.settle_rows(cx);
    tabs
}

fn row(browser: &Browser, cx: &mut TestAppContext, tab: &TabId) -> gpui::Bounds<gpui::Pixels> {
    browser
        .bounds(cx, selector("tab-row", tab.as_str()))
        .unwrap_or_else(|| panic!("row {tab:?} is on screen"))
}

fn split(browser: &Browser, cx: &mut TestAppContext, panes: &[TabId]) -> &'static str {
    browser.act(
        cx,
        Action::SplitTabs {
            tabs: panes.to_vec(),
            orientation: ardia_state::model::Orientation::Horizontal,
        },
    );
    browser.redraw(cx);
    browser.settle_rows(cx);
    let id = browser
        .state()
        .split_of(panes[0].as_str())
        .expect("a split")
        .id
        .clone();
    selector("split-row", id.as_str())
}

fn panes_of(browser: &Browser, tab: &TabId) -> Option<Vec<TabId>> {
    browser.state().split_of(tab.as_str()).map(|s| s.tab_ids())
}

fn lift(visual: &mut VisualTestContext, from: Point<gpui::Pixels>, by: Point<gpui::Pixels>) {
    visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_move(from + by, MouseButton::Left, Modifiers::none());
    visual.run_until_parked();
}

fn glide(visual: &mut VisualTestContext, to: Point<gpui::Pixels>) {
    for _ in 0..2 {
        visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        visual.run_until_parked();
    }
}

fn rest(visual: &mut VisualTestContext, on: Point<gpui::Pixels>) {
    glide(visual, on);
    std::thread::sleep(Duration::from_millis(
        crate::sidebar::drag::SPLIT_HOLD_MS + 40,
    ));
    visual.simulate_mouse_move(
        on + point(px(1.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual.run_until_parked();
}

fn keep_holding(visual: &mut VisualTestContext, on: Point<gpui::Pixels>) {
    std::thread::sleep(Duration::from_millis(
        crate::sidebar::drag::SPLIT_STAGE_MS - crate::sidebar::drag::SPLIT_HOLD_MS + 40,
    ));
    visual.simulate_mouse_move(
        on + point(px(2.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual.run_until_parked();
}

fn group_named(browser: &Browser, cx: &mut TestAppContext, tabs: &[TabId]) -> ardia_state::GroupId {
    browser.act(
        cx,
        Action::CreateGroup {
            tabs: tabs.to_vec(),
            name: "Work".into(),
        },
    );
    browser.redraw(cx);
    browser.settle_rows(cx);
    browser
        .state()
        .group_of(tabs[0].as_str())
        .expect("a group")
        .id
        .clone()
}

fn hold_and_drop(browser: &Browser, cx: &mut TestAppContext, from: &TabId, onto: &TabId) {
    let start = row(browser, cx, from);
    let target = row(browser, cx, onto);
    let by = if start.center().y > target.center().y {
        -12.
    } else {
        12.
    };
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, start.center(), down(by));
    rest(&mut visual, target.center());
    release(&mut visual, target.center() + point(px(1.), px(0.)));
}

fn release(visual: &mut VisualTestContext, at: Point<gpui::Pixels>) {
    visual.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    visual.run_until_parked();
}

fn down(by: f32) -> Point<gpui::Pixels> {
    point(px(0.), px(by))
}

#[gpui::test]
fn holding_a_tab_on_another_makes_a_group_with_the_target_first(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let active = browser.active();
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(12.));
    rest(&mut visual, onto.center());
    assert!(
        visual.debug_bounds("group-drop-ring").is_some(),
        "the held-over row shows the group ring"
    );
    assert!(
        crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s.preview.is_none()),
        "no split preview while the hold makes a group"
    );
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    let group = state
        .group_of(t[1].as_str())
        .expect("the target is grouped");
    assert_eq!(group.tab_ids, vec![t[1].clone(), t[3].clone()]);
    assert!(!group.collapsed, "a new group opens expanded");
    assert!(state.split_of(t[3].as_str()).is_none());
    let order = order(&browser);
    assert!(at(&order, &t[0]) < at(&order, &t[1]), "{order:?}");
    assert_eq!(at(&order, &t[1]) + 1, at(&order, &t[3]), "{order:?}");
    assert!(at(&order, &t[3]) < at(&order, &t[2]), "{order:?}");
    assert_eq!(browser.active(), active, "the active tab stays active");
}

#[gpui::test]
fn holding_the_active_tab_keeps_it_active_in_its_new_group(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    browser.act(cx, Action::ActivateTab { tab: t[2].clone() });
    browser.redraw(cx);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    assert_eq!(
        state.group_of(t[0].as_str()).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[2].clone()])
    );
    assert_eq!(browser.active(), t[2]);
}

#[gpui::test]
fn letting_go_before_the_hold_ends_only_reorders(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(12.));
    glide(&mut visual, onto.center());
    assert!(visual.debug_bounds("group-drop-ring").is_none());
    release(&mut visual, onto.center());
    assert!(browser.state().group_of(t[3].as_str()).is_none());
    assert!(browser.state().group_of(t[1].as_str()).is_none());
    assert_ne!(order(&browser), t, "the row moved");
}

#[gpui::test]
fn holding_a_split_row_on_a_tab_groups_the_whole_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let split_row = split(&browser, cx, &[t[2].clone(), t[3].clone()]);
    let from = browser.bounds(cx, split_row).expect("the split row");
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    assert_eq!(
        state.group_of(t[0].as_str()).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[2].clone(), t[3].clone()])
    );
    assert_eq!(
        panes_of(&browser, &t[2]),
        Some(vec![t[2].clone(), t[3].clone()])
    );
}

#[gpui::test]
fn holding_a_tab_on_a_split_row_groups_the_tab_with_the_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let split_row = split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let from = row(&browser, cx, &t[2]);
    let onto = browser.bounds(cx, split_row).expect("the split row");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    assert!(visual.debug_bounds("group-drop-ring").is_some());
    assert!(visual.debug_bounds("split-row-preview").is_none());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    assert_eq!(
        state.group_of(t[0].as_str()).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[1].clone(), t[2].clone()])
    );
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[1].clone()])
    );
}

#[gpui::test]
fn holding_on_a_pinned_row_makes_a_pinned_group_in_its_place(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    browser.act(
        cx,
        Action::PinTabs {
            tabs: vec![t[0].clone()],
            pin: Some(ardia_state::model::TabPin::Row),
        },
    );
    browser.redraw(cx);
    browser.settle_rows(cx);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    let group = state.group_of(t[0].as_str()).expect("a group");
    assert!(group.pinned, "the group stays in the pinned rows");
    assert_eq!(group.tab_ids, vec![t[0].clone(), t[2].clone()]);
}

#[gpui::test]
fn with_split_view_chosen_holding_opens_a_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    browser.hold_makes(cx, "split");
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    let right = point(onto.origin.x + onto.size.width * 0.75, onto.center().y);
    rest(&mut visual, right);
    assert!(visual.debug_bounds("group-drop-ring").is_none());
    assert!(crate::sidebar::drag::with_drag(
        browser.window.as_str(),
        |s| s.preview.is_some()
    ));
    release(&mut visual, right + point(px(1.), px(0.)));
    let state = browser.state();
    assert!(state.group_of(t[0].as_str()).is_none());
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[2].clone()])
    );
}

fn chip(browser: &Browser, cx: &mut TestAppContext, tab: &TabId) -> gpui::Bounds<gpui::Pixels> {
    browser
        .bounds(cx, selector("split-pane", tab.as_str()))
        .unwrap_or_else(|| panic!("pane chip {tab:?} is on screen"))
}

#[gpui::test]
fn dragging_a_pane_chip_sideways_reorders_the_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let b = chip(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, a.center(), point(px(14.), px(0.)));
    glide(&mut visual, b.center());
    assert!(
        visual.debug_bounds("split-pane-room").is_some(),
        "the capsule makes room for the pane"
    );
    assert!(
        visual
            .debug_bounds(selector("split-pane", t[0].as_str()))
            .is_none(),
        "the dragged pane rides the ghost"
    );
    assert_eq!(
        crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s
            .ghost
            .as_ref()
            .and_then(|g| g.chip.map(|c| c.0))),
        Some(f32::from(a.size.width)),
        "the ghost is the pane chip"
    );
    release(&mut visual, b.center());
    assert_eq!(
        panes_of(&browser, &t[1]),
        Some(vec![t[1].clone(), t[0].clone()])
    );
}

#[gpui::test]
fn a_pane_chip_let_go_in_its_own_place_changes_nothing(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    split(&browser, cx, &[t[0].clone(), t[1].clone(), t[2].clone()]);
    let b = chip(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, b.center(), point(px(14.), px(0.)));
    glide(&mut visual, b.center());
    release(&mut visual, b.center());
    assert_eq!(panes_of(&browser, &t[0]), Some(t.clone()));
}

#[gpui::test]
fn dragging_the_first_of_three_panes_to_the_end_reorders_them(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    split(&browser, cx, &[t[0].clone(), t[1].clone(), t[2].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let c = chip(&browser, cx, &t[2]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, a.center(), point(px(14.), px(0.)));
    glide(&mut visual, c.center());
    release(&mut visual, c.center());
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[1].clone(), t[2].clone(), t[0].clone()])
    );
}

#[gpui::test]
fn dragging_a_pane_chip_onto_the_list_takes_it_out_of_the_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let onto = row(&browser, cx, &t[3]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, a.center(), down(14.));
    let target = onto.center() + down(8.);
    glide(&mut visual, target);
    assert!(visual.debug_bounds("split-pane-room").is_some());
    release(&mut visual, target);
    let state = browser.state();
    assert!(
        state.split_of(t[0].as_str()).is_none(),
        "a lone pane dissolves the split"
    );
    assert!(state.split_of(t[1].as_str()).is_none());
    let order = order(&browser);
    assert_eq!(at(&order, &t[3]) + 1, at(&order, &t[0]), "{order:?}");
}

#[gpui::test]
fn a_pane_dragged_out_of_three_leaves_the_other_two_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    split(&browser, cx, &[t[0].clone(), t[1].clone(), t[2].clone()]);
    let b = chip(&browser, cx, &t[1]);
    let onto = row(&browser, cx, &t[3]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, b.center(), down(14.));
    let target = onto.center() + down(8.);
    glide(&mut visual, target);
    release(&mut visual, target);
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[2].clone()])
    );
    assert!(browser.state().split_of(t[1].as_str()).is_none());
    let order = order(&browser);
    assert_eq!(at(&order, &t[3]) + 1, at(&order, &t[1]), "{order:?}");
}

#[gpui::test]
fn a_pane_dragged_into_a_group_joins_it_alone(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    browser.act(
        cx,
        Action::CreateGroup {
            tabs: vec![t[0].clone(), t[1].clone()],
            name: "Work".into(),
        },
    );
    browser.redraw(cx);
    split(&browser, cx, &[t[2].clone(), t[3].clone()]);
    let pane = chip(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, pane.center(), down(-14.));
    let target = onto.center() - down(8.);
    glide(&mut visual, target);
    release(&mut visual, target);
    let state = browser.state();
    assert_eq!(
        state.group_of(t[3].as_str()).map(|g| g.id.clone()),
        state.group_of(t[0].as_str()).map(|g| g.id.clone())
    );
    assert!(
        state.group_of(t[2].as_str()).is_none(),
        "the other pane stays put"
    );
    assert!(state.split_of(t[3].as_str()).is_none());
}

#[gpui::test]
fn a_pane_held_on_a_tab_groups_only_that_pane(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    split(&browser, cx, &[t[1].clone(), t[2].clone(), t[3].clone()]);
    let pane = chip(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, pane.center(), down(-14.));
    rest(&mut visual, onto.center());
    assert!(visual.debug_bounds("group-drop-ring").is_some());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    let state = browser.state();
    assert_eq!(
        state.group_of(t[0].as_str()).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[3].clone()])
    );
    assert_eq!(
        panes_of(&browser, &t[1]),
        Some(vec![t[1].clone(), t[2].clone()])
    );
}

#[gpui::test]
fn a_pane_dragged_onto_top_apps_is_pinned_alone(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    split(&browser, cx, &[t[1].clone(), t[2].clone()]);
    let pane = chip(&browser, cx, &t[1]);
    let first = order(&browser)[0].clone();
    let top = row(&browser, cx, &first);
    let list_top = browser
        .bounds(cx, "clear-divider")
        .map_or(top.origin.y, |divider| divider.origin.y);
    let target = point(top.center().x, list_top - px(4.));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, pane.center(), down(-14.));
    glide(&mut visual, target);
    glide(&mut visual, target);
    release(&mut visual, target);
    let state = browser.state();
    assert!(
        state
            .tab(t[1].as_str())
            .and_then(|tab| tab.pin.clone())
            .is_some_and(|pin| pin.is_tile()),
        "the pane became a Top App"
    );
    assert!(state.split_of(t[2].as_str()).is_none());
    assert!(
        state
            .tab(t[2].as_str())
            .is_some_and(|tab| tab.pin.is_none())
    );
}

#[gpui::test]
fn clicking_a_pane_chip_still_shows_that_pane(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 2);
    split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    browser.act(cx, Action::ActivateTab { tab: t[1].clone() });
    browser.redraw(cx);
    let a = chip(&browser, cx, &t[0]);
    cx.executor().advance_clock(super::support::CLICK_REACH);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(a.center(), MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_move(
        a.center() + point(px(3.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual.run_until_parked();
    release(&mut visual, a.center() + point(px(3.), px(0.)));
    assert_eq!(browser.active(), t[0]);
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[1].clone()])
    );
    assert!(!crate::sidebar::drag::with_drag(
        browser.window.as_str(),
        |s| s.dragging.is_some()
    ));
}

#[gpui::test]
fn option_dragging_a_pane_chip_moves_the_whole_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let onto = row(&browser, cx, &t[3]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(a.center(), MouseButton::Left, Modifiers::alt());
    visual.run_until_parked();
    visual.simulate_mouse_move(a.center() + down(14.), MouseButton::Left, Modifiers::alt());
    visual.run_until_parked();
    let target = onto.center() + down(8.);
    glide(&mut visual, target);
    release(&mut visual, target);
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[1].clone()])
    );
    let order = order(&browser);
    assert!(at(&order, &t[3]) < at(&order, &t[0]), "{order:?}");
    assert_eq!(at(&order, &t[0]) + 1, at(&order, &t[1]), "{order:?}");
}

#[gpui::test]
fn option_pressed_and_moved_in_one_tick_moves_the_whole_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let split_row = split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let onto = row(&browser, cx, &t[3]);
    let key = crate::sidebar::drag::split_row_key(
        browser
            .state()
            .split_of(t[0].as_str())
            .expect("a split")
            .id
            .as_str(),
    );
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    let lifted = a.center() + down(14.);
    visual.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: a.center(),
                modifiers: Modifiers::alt(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: lifted,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::alt(),
            }),
            cx,
        );
    });
    assert_eq!(
        crate::sidebar::drag::live_drag(browser.window.as_str()),
        Some(key),
        "the press's own ⌥ picks the whole split"
    );
    visual.run_until_parked();
    let target = onto.center() + down(8.);
    glide(&mut visual, target);
    release(&mut visual, target);
    assert!(browser.bounds(cx, split_row).is_some());
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[1].clone()])
    );
    let order = order(&browser);
    assert!(at(&order, &t[3]) < at(&order, &t[0]), "{order:?}");
    assert_eq!(at(&order, &t[0]) + 1, at(&order, &t[1]), "{order:?}");
}

#[gpui::test]
fn a_plain_press_after_an_option_press_drags_one_pane_again(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    split(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let a = chip(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(a.center(), MouseButton::Left, Modifiers::alt());
    visual.simulate_mouse_up(a.center(), MouseButton::Left, Modifiers::alt());
    visual.run_until_parked();
    let onto = row(&browser, cx, &t[3]);
    let a = chip(&browser, cx, &t[0]);
    lift(&mut visual, a.center(), down(14.));
    let target = onto.center() + down(8.);
    glide(&mut visual, target);
    release(&mut visual, target);
    assert!(browser.state().split_of(t[0].as_str()).is_none());
}

#[gpui::test]
fn an_ungrouped_tab_held_on_a_grouped_row_makes_a_nested_group(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let parent = group_named(&browser, cx, &[t[0].clone(), t[1].clone()]);
    hold_and_drop(&browser, cx, &t[3], &t[0]);
    let state = browser.state();
    let child = state.group_of(t[0].as_str()).expect("the target's group");
    assert_ne!(child.id, parent, "a new group, not the old one");
    assert_eq!(child.parent_id.as_ref(), Some(&parent));
    assert_eq!(child.tab_ids, vec![t[0].clone(), t[3].clone()]);
    assert!(!child.collapsed);
    assert_eq!(
        state.group_of(t[1].as_str()).map(|g| g.id.clone()),
        Some(parent.clone())
    );
    assert_eq!(
        state.groups.get(&parent).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[3].clone(), t[1].clone()])
    );
}

#[gpui::test]
fn a_tab_held_on_a_sibling_in_its_own_group_nests_them(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let parent = group_named(&browser, cx, &[t[0].clone(), t[1].clone(), t[2].clone()]);
    hold_and_drop(&browser, cx, &t[2], &t[0]);
    let state = browser.state();
    let child = state.group_of(t[0].as_str()).expect("the target's group");
    assert_eq!(child.parent_id.as_ref(), Some(&parent));
    assert_eq!(child.tab_ids, vec![t[0].clone(), t[2].clone()]);
    assert_eq!(
        state.group_of(t[1].as_str()).map(|g| g.id.clone()),
        Some(parent)
    );
}

#[gpui::test]
fn a_tab_from_another_group_held_on_a_grouped_row_nests_there(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let first = group_named(&browser, cx, &[t[0].clone(), t[1].clone()]);
    let second = group_named(&browser, cx, &[t[2].clone(), t[3].clone()]);
    hold_and_drop(&browser, cx, &t[3], &t[0]);
    let state = browser.state();
    let child = state.group_of(t[0].as_str()).expect("the target's group");
    assert_eq!(child.parent_id.as_ref(), Some(&first));
    assert_eq!(child.tab_ids, vec![t[0].clone(), t[3].clone()]);
    assert_eq!(
        state.groups.get(&second).map(|g| g.tab_ids.clone()),
        Some(vec![t[2].clone()])
    );
}

#[gpui::test]
fn holding_inside_a_nested_group_nests_one_level_deeper(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let parent = group_named(&browser, cx, &[t[0].clone(), t[1].clone(), t[2].clone()]);
    hold_and_drop(&browser, cx, &t[1], &t[0]);
    let middle = browser
        .state()
        .group_of(t[0].as_str())
        .expect("a nested group")
        .id
        .clone();
    assert_ne!(middle, parent);
    browser.settle_rows(cx);
    hold_and_drop(&browser, cx, &t[2], &t[0]);
    let state = browser.state();
    let inner = state.group_of(t[0].as_str()).expect("the innermost group");
    assert_eq!(inner.parent_id.as_ref(), Some(&middle));
    assert_eq!(inner.tab_ids, vec![t[0].clone(), t[2].clone()]);
    assert_eq!(
        state.groups.get(&middle).and_then(|g| g.parent_id.clone()),
        Some(parent)
    );
}

#[gpui::test]
fn ungrouping_the_parent_lifts_the_nested_group_up(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let parent = group_named(&browser, cx, &[t[0].clone(), t[1].clone()]);
    hold_and_drop(&browser, cx, &t[3], &t[0]);
    let child = browser
        .state()
        .group_of(t[0].as_str())
        .expect("a nested group")
        .id
        .clone();
    browser.act(
        cx,
        Action::Ungroup {
            group: parent.clone(),
        },
    );
    let state = browser.state();
    assert!(!state.groups.contains_key(&parent));
    let kept = state.groups.get(&child).expect("the nested group stays");
    assert_eq!(kept.parent_id, None);
    assert_eq!(kept.tab_ids, vec![t[0].clone(), t[3].clone()]);
    assert!(state.group_of(t[1].as_str()).is_none());
}

#[gpui::test]
fn holding_past_the_group_stage_hands_over_to_a_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let right = point(onto.origin.x + onto.size.width * 0.75, onto.center().y);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, right);
    assert!(visual.debug_bounds("group-drop-ring").is_some());
    keep_holding(&mut visual, right);
    let (preview, ring) = crate::sidebar::drag::with_drag(browser.window.as_str(), |s| {
        (
            s.preview.as_ref().map(|p| p.tab.clone()),
            s.group_preview.as_ref().map(|p| p.shown.target_value()),
        )
    });
    assert_eq!(preview, Some(t[0].clone()), "the split preview takes over");
    assert_eq!(ring, Some(0.0), "the group ring fades out");
    release(&mut visual, right + point(px(2.), px(0.)));
    let state = browser.state();
    assert!(state.group_of(t[0].as_str()).is_none(), "no group");
    assert_eq!(
        panes_of(&browser, &t[0]),
        Some(vec![t[0].clone(), t[2].clone()])
    );
}

#[gpui::test]
fn leaving_the_band_in_the_split_stage_disarms_it(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    keep_holding(&mut visual, onto.center());
    assert!(crate::sidebar::drag::with_drag(
        browser.window.as_str(),
        |s| matches!(s.spot, Some(crate::sidebar::drag::DropSpot::Split(..)))
    ));
    let off = point(onto.center().x, onto.origin.y + px(3.));
    glide(&mut visual, off);
    assert!(crate::sidebar::drag::with_drag(
        browser.window.as_str(),
        |s| !matches!(
            s.spot,
            Some(
                crate::sidebar::drag::DropSpot::Split(..)
                    | crate::sidebar::drag::DropSpot::Group(_)
            )
        )
    ));
    release(&mut visual, off);
    let state = browser.state();
    assert!(state.split_of(t[2].as_str()).is_none());
    assert!(state.group_of(t[2].as_str()).is_none());
}

#[gpui::test]
fn the_owners_hold_drags_the_row_under_a_split_onto_the_next_row(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 6);
    split(&browser, cx, &[t[1].clone(), t[2].clone()]);
    browser.act(cx, Action::ActivateTab { tab: t[5].clone() });
    browser.redraw(cx);
    browser.settle_rows(cx);
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[4]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(12.));
    glide(&mut visual, onto.center());
    let held = crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s.spot.clone());
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(16));
        browser.redraw(cx);
    }
    let at = row(&browser, cx, &t[4]);
    glide(&mut visual, at.center());
    rest(&mut visual, at.center());
    assert!(
        crate::sidebar::drag::with_drag(browser.window.as_str(), |s| matches!(
            s.spot,
            Some(crate::sidebar::drag::DropSpot::Group(_))
        )),
        "the hold arms a group, spot before rest was {held:?}"
    );
    release(&mut visual, at.center() + point(px(1.), px(0.)));
    let state = browser.state();
    let group = state
        .group_of(t[4].as_str())
        .unwrap_or_else(|| panic!("a group is made: order {:?}", order(&browser)));
    assert_eq!(group.tab_ids, vec![t[4].clone(), t[3].clone()]);
}

#[gpui::test]
fn the_owners_hold_onto_the_first_row_under_pinned_rows_makes_a_group(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 6);
    split(&browser, cx, &[t[1].clone(), t[2].clone()]);
    browser.act(
        cx,
        Action::PinTabs {
            tabs: vec![t[0].clone(), t[1].clone(), t[2].clone()],
            pin: Some(ardia_state::model::TabPin::Row),
        },
    );
    browser.redraw(cx);
    browser.act(cx, Action::ActivateTab { tab: t[5].clone() });
    browser.redraw(cx);
    browser.settle_rows(cx);
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[4]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(12.));
    glide(&mut visual, onto.center());
    let held = crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s.spot.clone());
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(16));
        browser.redraw(cx);
    }
    let at = row(&browser, cx, &t[4]);
    glide(&mut visual, at.center());
    rest(&mut visual, at.center());
    assert!(
        crate::sidebar::drag::with_drag(browser.window.as_str(), |s| matches!(
            s.spot,
            Some(crate::sidebar::drag::DropSpot::Group(_))
        )),
        "the hold arms a group, spot before rest was {held:?}"
    );
    release(&mut visual, at.center() + point(px(1.), px(0.)));
    let state = browser.state();
    let group = state
        .group_of(t[4].as_str())
        .unwrap_or_else(|| panic!("a group is made: order {:?}", order(&browser)));
    assert_eq!(group.tab_ids, vec![t[4].clone(), t[3].clone()]);
}

#[gpui::test]
fn an_armed_hold_survives_the_small_slip_of_a_trackpad_release(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(12.));
    rest(&mut visual, onto.center());
    assert!(visual.debug_bounds("group-drop-ring").is_some());
    let slipped = point(onto.center().x, onto.origin.y + onto.size.height * 0.82);
    visual.simulate_mouse_move(slipped, MouseButton::Left, Modifiers::none());
    visual.run_until_parked();
    release(&mut visual, slipped);
    let state = browser.state();
    assert_eq!(
        state.group_of(t[1].as_str()).map(|g| g.tab_ids.clone()),
        Some(vec![t[1].clone(), t[3].clone()]),
        "the release a few points below the band still makes the group"
    );
}

fn creep(visual: &mut VisualTestContext, from: Point<gpui::Pixels>, to: Point<gpui::Pixels>) {
    let steps = (f32::from((to.y - from.y).abs()) / 2.0).ceil().max(1.0) as usize;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let at = point(from.x, from.y + (to.y - from.y) * t);
        visual.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        visual.run_until_parked();
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[gpui::test]
fn the_owners_first_attempt_creeps_onto_the_row_past_its_own_slot(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 5);
    let from = row(&browser, cx, &t[1]);
    let next = row(&browser, cx, &t[2]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(from.center(), MouseButton::Left, Modifiers::none());
    creep(&mut visual, from.center(), next.center());
    rest(&mut visual, next.center());
    assert!(
        crate::sidebar::drag::with_drag(browser.window.as_str(), |s| matches!(
            s.spot,
            Some(crate::sidebar::drag::DropSpot::Group(_))
        )),
        "resting on the next row arms the hold there"
    );
    release(&mut visual, next.center() + point(px(1.), px(0.)));
    assert_eq!(
        browser
            .state()
            .group_of(t[2].as_str())
            .map(|g| g.tab_ids.clone()),
        Some(vec![t[2].clone(), t[1].clone()])
    );
}

#[gpui::test]
fn resting_in_the_dragged_rows_own_slot_arms_nothing_like_the_old_app(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 5);
    let before = order(&browser);
    let from = row(&browser, cx, &t[1]);
    let inside = from.center() + down(f32::from(from.size.height) * 0.45);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(from.center(), MouseButton::Left, Modifiers::none());
    creep(&mut visual, from.center(), inside);
    rest(&mut visual, inside);
    assert!(visual.debug_bounds("group-drop-ring").is_none());
    release(&mut visual, inside + point(px(1.), px(0.)));
    assert!(browser.state().group_of(t[1].as_str()).is_none());
    assert_eq!(order(&browser), before, "it drops back where it was");
}

#[gpui::test]
fn a_row_dropped_just_under_the_last_pinned_group_lands_inside_it(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 5);
    browser.act(
        cx,
        Action::GroupTabs {
            tabs: vec![t[0].clone(), t[1].clone()],
            name: "Pinned".into(),
            pinned: true,
        },
    );
    browser.redraw(cx);
    browser.settle_rows(cx);
    let group = browser
        .state()
        .group_of(t[0].as_str())
        .expect("a pinned group")
        .id
        .clone();
    assert!(browser.state().groups.get(&group).is_some_and(|g| g.pinned));
    let last = row(&browser, cx, &t[1]);
    let from = row(&browser, cx, &t[4]);
    let under = point(last.center().x, last.bottom() + px(6.));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    visual.simulate_mouse_down(from.center(), MouseButton::Left, Modifiers::none());
    creep(&mut visual, from.center(), under);
    glide(&mut visual, under);
    let spot = crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s.spot.clone());
    release(&mut visual, under);
    let state = browser.state();
    assert_eq!(
        state.group_of(t[4].as_str()).map(|g| g.id.clone()),
        Some(group.clone()),
        "spot at release {spot:?}"
    );
    assert_eq!(
        state.groups.get(&group).map(|g| g.tab_ids.clone()),
        Some(vec![t[0].clone(), t[1].clone(), t[4].clone()])
    );
}

fn frames_as_the_platform_asks(browser: &Browser, cx: &mut TestAppContext, frames: usize) {
    for _ in 0..frames {
        std::thread::sleep(Duration::from_millis(16));
        gpui::AppContext::update_window(cx, browser.handle.into(), |_, window, cx| {
            window.simulate_next_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }
}

fn lowest_drawn_edge_in(
    browser: &Browser,
    cx: &mut TestAppContext,
    row: gpui::Bounds<gpui::Pixels>,
) -> Option<gpui::Pixels> {
    gpui::AppContext::update_window(cx, browser.handle.into(), |_, window, _| {
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .map(|q| {
                let top = px(q.bounds.origin.y.0 / scale);
                let bottom = px((q.bounds.origin.y.0 + q.bounds.size.height.0) / scale);
                let shown = px((q.content_mask.bounds.origin.y.0
                    + q.content_mask.bounds.size.height.0)
                    / scale);
                (top, bottom, bottom.min(shown))
            })
            .filter(|(top, bottom, _)| {
                *top >= row.top() - px(0.5) && *bottom <= row.bottom() + px(0.5)
            })
            .map(|(_, _, drawn)| drawn)
            .reduce(gpui::Pixels::max)
    })
    .expect("the window is open")
}

#[gpui::test]
fn a_held_rows_new_group_draws_its_last_frame_unclipped_with_no_more_input(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 5);
    browser.act(cx, Action::ActivateTab { tab: t[4].clone() });
    browser.redraw(cx);
    browser.settle_rows(cx);
    std::thread::sleep(crate::window::browser_window::PAGE_FOCUS_RESTORE_WINDOW);
    frames_as_the_platform_asks(&browser, cx, 4);
    let from = row(&browser, cx, &t[4]);
    let onto = row(&browser, cx, &t[1]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    rest(&mut visual, onto.center());
    release(&mut visual, onto.center() + point(px(1.), px(0.)));
    assert_eq!(
        browser
            .state()
            .group_of(t[1].as_str())
            .map(|g| g.tab_ids.clone()),
        Some(vec![t[1].clone(), t[4].clone()])
    );
    frames_as_the_platform_asks(&browser, cx, 60);
    let held = row(&browser, cx, &t[4]);
    let drawn = lowest_drawn_edge_in(&browser, cx, held);
    assert!(
        drawn.is_some_and(|edge| edge >= held.bottom() - px(2.)),
        "with no more input, the last frame still cuts the held row {held:?} off at {drawn:?}"
    );
}

fn spot_now(browser: &Browser) -> Option<crate::sidebar::drag::DropSpot> {
    crate::sidebar::drag::with_drag(browser.window.as_str(), |s| s.spot.clone())
}

fn splits_now(browser: &Browser) -> bool {
    matches!(
        spot_now(browser),
        Some(crate::sidebar::drag::DropSpot::Split(..))
    )
}

fn groups_now(browser: &Browser) -> bool {
    matches!(
        spot_now(browser),
        Some(crate::sidebar::drag::DropSpot::Group(_))
    )
}

fn wander(visual: &mut VisualTestContext, on: Point<gpui::Pixels>, for_ms: u64) {
    let started = std::time::Instant::now();
    let mut step = 0;
    while started.elapsed() < Duration::from_millis(for_ms) {
        step += 1;
        let dx = if step % 2 == 0 { -8. } else { 8. };
        visual.simulate_mouse_move(
            on + point(px(dx), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        visual.run_until_parked();
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_still(visual: &mut VisualTestContext, on: Point<gpui::Pixels>, for_ms: u64, nudge: f32) {
    std::thread::sleep(Duration::from_millis(for_ms));
    visual.simulate_mouse_move(
        on + point(px(nudge), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual.run_until_parked();
}

#[gpui::test]
fn a_hold_that_keeps_moving_on_the_row_still_reaches_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    glide(&mut visual, onto.center());
    wander(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_HOLD_MS + 60,
    );
    assert!(
        groups_now(&browser),
        "moving over the row shows the group first: {:?}",
        spot_now(&browser)
    );
    wander(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_STAGE_MS,
    );
    assert!(
        splits_now(&browser),
        "the split timer runs from the moment the hover began, movement or not: {:?}",
        spot_now(&browser)
    );
    release(&mut visual, onto.center());
    assert_eq!(
        panes_of(&browser, &t[0]).map(|p| p.len()),
        Some(2),
        "the drop commits the split it showed"
    );
}

#[gpui::test]
fn a_hold_kept_still_on_the_row_reaches_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    glide(&mut visual, onto.center());
    wait_still(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_HOLD_MS + 40,
        1.0,
    );
    assert!(groups_now(&browser), "{:?}", spot_now(&browser));
    wait_still(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_STAGE_MS - crate::sidebar::drag::SPLIT_HOLD_MS + 40,
        2.0,
    );
    assert!(splits_now(&browser), "{:?}", spot_now(&browser));
}

#[gpui::test]
fn a_split_hold_kept_still_stays_split(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    glide(&mut visual, onto.center());
    wander(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_STAGE_MS + 60,
    );
    assert!(splits_now(&browser), "{:?}", spot_now(&browser));
    for step in 0..6 {
        wait_still(&mut visual, onto.center(), 250, 1.0 + (step % 2) as f32);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(16));
            browser.redraw(cx);
        }
        assert!(
            splits_now(&browser),
            "holding still after the split never turns it back into a group: {:?}",
            spot_now(&browser)
        );
    }
}

#[gpui::test]
fn leaving_the_row_and_coming_back_starts_the_hold_again(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 4);
    let from = row(&browser, cx, &t[3]);
    let onto = row(&browser, cx, &t[0]);
    let away = row(&browser, cx, &t[2]);
    let away = point(away.center().x, away.origin.y + px(2.));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    glide(&mut visual, onto.center());
    wander(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_STAGE_MS + 60,
    );
    assert!(splits_now(&browser), "{:?}", spot_now(&browser));
    glide(&mut visual, away);
    assert!(
        !splits_now(&browser) && !groups_now(&browser),
        "leaving the row ends its hold: {:?}",
        spot_now(&browser)
    );
    glide(&mut visual, onto.center());
    assert!(
        !splits_now(&browser) && !groups_now(&browser),
        "coming back starts over: {:?}",
        spot_now(&browser)
    );
    wait_still(
        &mut visual,
        onto.center(),
        crate::sidebar::drag::SPLIT_HOLD_MS + 40,
        1.0,
    );
    assert!(
        groups_now(&browser),
        "the group shows first again: {:?}",
        spot_now(&browser)
    );
}

fn idle(visual: &mut VisualTestContext, for_ms: u64) {
    std::thread::sleep(Duration::from_millis(for_ms));
    visual
        .executor()
        .advance_clock(Duration::from_millis(for_ms));
    visual.run_until_parked();
}

#[gpui::test]
fn a_hold_left_alone_reaches_group_then_split_on_its_own_timers(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let t = tabs(&browser, cx, 3);
    let from = row(&browser, cx, &t[2]);
    let onto = row(&browser, cx, &t[0]);
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    lift(&mut visual, from.center(), down(-12.));
    glide(&mut visual, onto.center());
    idle(&mut visual, crate::sidebar::drag::SPLIT_HOLD_MS + 40);
    assert!(
        groups_now(&browser),
        "with no pointer event the hold's own timer shows the group: {:?}",
        spot_now(&browser)
    );
    idle(
        &mut visual,
        crate::sidebar::drag::SPLIT_STAGE_MS - crate::sidebar::drag::SPLIT_HOLD_MS + 40,
    );
    assert!(
        splits_now(&browser),
        "and then the split: {:?}",
        spot_now(&browser)
    );
}
