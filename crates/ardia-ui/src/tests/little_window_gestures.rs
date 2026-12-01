use std::sync::Arc;

use ardia_state::settings::SettingsPatch;
use ardia_state::windows::WindowKind;
use ardia_state::{Action, WindowId};
use gpui::{TestAppContext, TouchPhase, VisualTestContext, WindowHandle};

use super::support::Browser;
use crate::content::peek_motion::PeekPhase;
use crate::little_ardia::LittleArdiaWindowView;
use crate::mock::{HostCall, MockUiHost};
use crate::window::page_overlays::HistoryDirection;
use crate::window::swipe_overlay::{PageSwipe, SwipePhase};
use crate::{OpenWindowTarget, UiHost, open_little_ardia_window};

fn gestures(on: bool) -> Action {
    Action::UpdateSettings {
        patch: SettingsPatch::new().set("littleWindowGestures", on),
        from_sync: false,
    }
}

fn pinch_at(
    visual: &mut VisualTestContext,
    at: gpui::Point<gpui::Pixels>,
    phase: TouchPhase,
    delta: f32,
) -> bool {
    visual.simulate_mouse_move(at, None, gpui::Modifiers::none());
    let propagates = visual.update(|window, cx| {
        window
            .dispatch_event(
                gpui::PlatformInput::Pinch(gpui::PinchEvent {
                    position: at,
                    delta,
                    modifiers: gpui::Modifiers::none(),
                    phase,
                    ..Default::default()
                }),
                cx,
            )
            .propagate
    });
    visual.run_until_parked();
    propagates
}

fn pinch(visual: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>, total: f32) -> [bool; 3] {
    [
        pinch_at(visual, at, TouchPhase::Started, 0.0),
        pinch_at(visual, at, TouchPhase::Moved, total),
        pinch_at(visual, at, TouchPhase::Ended, 0.0),
    ]
}

fn little_ardia(
    cx: &mut TestAppContext,
    host: &Arc<MockUiHost>,
) -> (WindowHandle<LittleArdiaWindowView>, WindowId) {
    cx.update(crate::bind_global_keybindings);
    let id = host
        .open_window(WindowKind::LittleArdia, Some("https://news.example/zoom"))
        .expect("a little window");
    let shared: Arc<dyn UiHost> = host.clone();
    let handle = cx
        .update(|cx| {
            open_little_ardia_window(
                shared,
                OpenWindowTarget {
                    window_id: id.clone(),
                    ..OpenWindowTarget::default()
                },
                cx,
            )
        })
        .expect("little ardia opens")
        .downcast::<LittleArdiaWindowView>()
        .expect("a little ardia window");
    cx.run_until_parked();
    (handle, id)
}

fn closed_or_moved(host: &MockUiHost, id: &WindowId) -> bool {
    host.calls()
        .iter()
        .any(|call| matches!(call, HostCall::CloseWindow(w) | HostCall::LittleToMain(w) if w == id))
}

#[gpui::test]
fn with_gestures_off_little_ardia_leaves_pinches_to_its_page_and_stays_open(
    cx: &mut TestAppContext,
) {
    let host = MockUiHost::fresh();
    host.act(gestures(false));
    let (handle, id) = little_ardia(cx, &host);
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let card = visual
        .debug_bounds("little-ardia-card")
        .expect("a page card");
    assert_eq!(
        pinch(&mut visual, card.center(), -0.4),
        [true; 3],
        "pinching in over the page reaches the page"
    );
    assert_eq!(
        pinch(&mut visual, card.center(), 0.5),
        [true; 3],
        "spreading over the page reaches the page"
    );
    let bar = card.origin - gpui::point(crate::scale::px(0.), crate::scale::px(12.));
    assert_eq!(pinch(&mut visual, bar, -0.4), [true; 3]);
    assert!(!closed_or_moved(&host, &id));
    assert!(host.store().snapshot().window(id.as_str()).is_some());
}

#[gpui::test]
fn with_gestures_on_a_pinch_in_little_ardia_is_kept_from_the_page_and_closes_it(
    cx: &mut TestAppContext,
) {
    let host = MockUiHost::fresh();
    assert!(host.store().snapshot().settings.little_window_gestures);
    let (handle, id) = little_ardia(cx, &host);
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let card = visual
        .debug_bounds("little-ardia-card")
        .expect("a page card");
    assert_eq!(pinch(&mut visual, card.center(), -0.3), [false; 3]);
    assert!(host.calls().contains(&HostCall::CloseWindow(id)));
}

#[gpui::test]
fn turning_gestures_off_mid_pinch_lets_the_claimed_pinch_finish(cx: &mut TestAppContext) {
    let host = MockUiHost::fresh();
    let (handle, id) = little_ardia(cx, &host);
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let card = visual
        .debug_bounds("little-ardia-card")
        .expect("a page card");
    assert!(!pinch_at(
        &mut visual,
        card.center(),
        TouchPhase::Started,
        0.0
    ));
    host.act(gestures(false));
    visual.run_until_parked();
    assert!(!pinch_at(
        &mut visual,
        card.center(),
        TouchPhase::Moved,
        0.1
    ));
    assert!(!pinch_at(
        &mut visual,
        card.center(),
        TouchPhase::Ended,
        0.0
    ));
    assert!(!closed_or_moved(&host, &id));
    assert_eq!(
        pinch(&mut visual, card.center(), -0.4),
        [true; 3],
        "the next pinch goes to the page"
    );
    assert!(!closed_or_moved(&host, &id));
}

fn swipe(window: &WindowId, host: &MockUiHost, phase: SwipePhase, distance: f32) {
    let tab = host
        .store()
        .snapshot()
        .active_tab(window.as_str())
        .map(|tab| tab.id.clone())
        .expect("a tab");
    host.swipe_page(
        window.clone(),
        PageSwipe {
            tab,
            phase,
            direction: HistoryDirection::Back,
            distance,
            dy: 0.0,
            velocity: 0.0,
        },
    );
}

fn swipe_back_without_history(cx: &mut TestAppContext, on: bool) -> bool {
    let host = MockUiHost::fresh();
    host.act(gestures(on));
    cx.update(|cx| cx.set_reduce_motion(true));
    let (_handle, id) = little_ardia(cx, &host);
    for (phase, distance) in [
        (SwipePhase::Began, 0.0),
        (SwipePhase::Changed, 200.0),
        (SwipePhase::Ended, 200.0),
    ] {
        swipe(&id, &host, phase, distance);
        cx.run_until_parked();
    }
    host.calls().contains(&HostCall::CloseWindow(id))
}

#[gpui::test]
fn with_gestures_on_a_back_swipe_with_no_history_closes_little_ardia(cx: &mut TestAppContext) {
    assert!(swipe_back_without_history(cx, true));
}

#[gpui::test]
fn with_gestures_off_a_back_swipe_with_no_history_leaves_little_ardia_open(
    cx: &mut TestAppContext,
) {
    assert!(!swipe_back_without_history(cx, false));
}

fn mouse_back_without_history(cx: &mut TestAppContext, on: bool) -> bool {
    let host = MockUiHost::fresh();
    host.act(gestures(on));
    cx.update(|cx| cx.set_reduce_motion(true));
    let (handle, id) = little_ardia(cx, &host);
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let card = visual
        .debug_bounds("little-ardia-card")
        .expect("a page card");
    let back = gpui::MouseButton::Navigate(gpui::NavigationDirection::Back);
    visual.simulate_mouse_down(card.center(), back, gpui::Modifiers::none());
    visual.simulate_mouse_up(card.center(), back, gpui::Modifiers::none());
    visual.run_until_parked();
    host.calls().contains(&HostCall::CloseWindow(id))
}

#[gpui::test]
fn with_gestures_on_the_mouse_back_button_closes_little_ardia_with_no_history(
    cx: &mut TestAppContext,
) {
    assert!(mouse_back_without_history(cx, true));
}

#[gpui::test]
fn with_gestures_off_the_mouse_back_button_leaves_little_ardia_open(cx: &mut TestAppContext) {
    assert!(!mouse_back_without_history(cx, false));
}

#[gpui::test]
fn with_gestures_off_a_pinch_on_a_peek_card_reaches_the_page_and_the_peek_stays(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    browser.act(cx, gestures(false));
    browser.act(
        cx,
        Action::OpenPeek {
            window: browser.window.clone(),
            url: "https://zoom.example".into(),
            source: None,
        },
    );
    browser.open_peek_fully(cx);
    let card = browser.bounds(cx, "peek-card").expect("a card");
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    assert_eq!(pinch(&mut visual, card.center(), -0.5), [true; 3]);
    assert_eq!(pinch(&mut visual, card.center(), 0.6), [true; 3]);
    assert_eq!(
        browser.view(cx, |view| view.peek_motion.motion().phase()),
        PeekPhase::Open
    );
    browser.settle_peek(cx);
    assert!(
        browser
            .state()
            .shown_peek(browser.window.as_str())
            .is_some()
    );

    browser.act(cx, gestures(true));
    let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
    assert!(
        !pinch_at(&mut visual, card.center(), TouchPhase::Started, 0.0),
        "turned back on, the card takes the pinch again"
    );
    assert_eq!(
        browser.view(cx, |view| view.peek_motion.motion().phase()),
        PeekPhase::Gesture
    );
}
