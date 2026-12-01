use std::time::Duration;

use ardia_state::{Action, ProfileId};
use gpui::{Modifiers, TestAppContext, VisualTestContext};

use super::support::Browser;
use crate::sidebar::motion_clock;

struct Trace {
    from: gpui::Rgba,
    to: gpui::Rgba,
    seen: Vec<gpui::Rgba>,
}

fn top(browser: &Browser, cx: &mut TestAppContext) -> gpui::Rgba {
    browser.view(cx, |view| {
        view.backdrop
            .shown()
            .map(|spec| spec.top)
            .expect("a backdrop")
    })
}

fn three_profiles(cx: &mut TestAppContext) -> (Browser, Vec<ProfileId>) {
    let browser = Browser::open(cx);
    for (name, color) in [
        ("Work", ardia_theme::ProfileColor::Green),
        ("School", ardia_theme::ProfileColor::Orange),
    ] {
        browser.act(
            cx,
            Action::CreateProfile {
                name: name.into(),
                color: Some(color),
                icon: None,
            },
        );
    }
    let order = browser.state().profile_order.to_vec();
    motion_clock::step_by_hand();
    browser.redraw(cx);
    settle(&browser, cx);
    (browser, order)
}

fn settle(browser: &Browser, cx: &mut TestAppContext) {
    for _ in 0..90 {
        motion_clock::advance(Duration::from_millis(16));
        browser.redraw(cx);
    }
}

fn film(
    browser: &Browser,
    cx: &mut TestAppContext,
    switch: impl FnOnce(&Browser, &mut TestAppContext),
) -> Trace {
    let from = top(browser, cx);
    switch(browser, cx);
    let mut seen = Vec::new();
    for _ in 0..40 {
        browser.redraw(cx);
        seen.push(top(browser, cx));
        motion_clock::advance(Duration::from_millis(16));
    }
    settle(browser, cx);
    Trace {
        from,
        to: top(browser, cx),
        seen,
    }
}

fn distance(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
    (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs() + (a.a - b.a).abs()
}

fn assert_cross_fades(trace: &Trace, how: &str) {
    let span = distance(trace.from, trace.to);
    assert!(
        span > 0.02,
        "{how}: the two profiles have different colours"
    );
    let extent = trace
        .seen
        .iter()
        .map(|c| distance(trace.from, *c))
        .fold(span, f32::max);
    let biggest_step = trace
        .seen
        .windows(2)
        .map(|pair| distance(pair[0], pair[1]))
        .chain(trace.seen.first().map(|first| distance(trace.from, *first)))
        .fold(0.0, f32::max);
    let between = trace
        .seen
        .iter()
        .filter(|c| distance(**c, trace.from) > span * 0.1 && distance(**c, trace.to) > span * 0.1)
        .count();
    assert!(
        between >= 4 && biggest_step < extent * 0.75,
        "{how}: the window colour cross-fades over several frames instead of jumping \
         (frames in between {between}, biggest step {biggest_step:.3} of {extent:.3})"
    );
}

#[gpui::test]
fn a_profile_shortcut_cross_fades_the_window_colour(cx: &mut TestAppContext) {
    let (browser, order) = three_profiles(cx);
    let next = order[1].clone();
    let trace = film(&browser, cx, |browser, cx| {
        browser.act(
            cx,
            Action::SwitchProfile {
                window: browser.window.clone(),
                profile: next,
            },
        );
    });
    motion_clock::run_freely();
    assert_cross_fades(&trace, "shortcut");
}

#[gpui::test]
fn clicking_a_far_profile_dot_fades_through_each_profile_it_passes(cx: &mut TestAppContext) {
    let (browser, order) = three_profiles(cx);
    let (first, middle, far) = (order[0].clone(), order[1].clone(), order[2].clone());
    let switch_to = |profile: &ProfileId, cx: &mut TestAppContext| {
        browser.act(
            cx,
            Action::SwitchProfile {
                window: browser.window.clone(),
                profile: profile.clone(),
            },
        );
        settle(&browser, cx);
    };
    switch_to(&middle, cx);
    let middle_colour = top(&browser, cx);
    switch_to(&first, cx);
    let selector: &'static str = Box::leak(format!("profile-dot:{far}").into_boxed_str());
    let dot = browser.bounds(cx, selector).expect("the far profile's dot");
    let trace = film(&browser, cx, |browser, cx| {
        let mut visual = VisualTestContext::from_window(browser.handle.into(), cx);
        visual.simulate_click(dot.center(), Modifiers::none());
    });
    motion_clock::run_freely();
    assert_eq!(
        browser
            .state()
            .window(browser.window.as_str())
            .map(|w| w.profile_id.clone()),
        Some(far)
    );
    assert_cross_fades(&trace, "dot click");
    let closest = trace
        .seen
        .iter()
        .map(|c| distance(*c, middle_colour))
        .fold(f32::MAX, f32::min);
    assert!(
        closest < distance(trace.from, middle_colour) * 0.25,
        "on the way to the far profile the window shows the middle profile's colour, as the old \
         ProfileTint stack did (closest {closest:.3})"
    );
    assert!(
        distance(trace.seen[0], trace.from) < distance(trace.from, middle_colour) * 0.5,
        "the fade starts from the profile it left, not from the middle profile"
    );
}
