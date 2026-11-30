use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use ardia_state::ProfileId;

pub use crate::swipe_pager::{
    CANCEL_DOMINANCE, Gate, Phase, RELEASE_VELOCITY, RUBBER_COEFFICIENT, RUBBER_LIMIT,
    SETTLE_RESPONSE, START_DISTANCE, START_DOMINANCE, WHEEL_BURST, WHEEL_COOLDOWN,
    WHEEL_LINE_THRESHOLD, banded, banded_between, critically_damped, release_target, rubber_band,
    sample_velocity, settle_omega, start_gate, stray_phase,
};
use crate::swipe_pager::{REST, SwipePager, Track, WheelBurst};

pub const TRACKING_SCALE: f32 = crate::swipe_pager::TRACKING_SCALE;
pub const WHEEL_THRESHOLD: f32 = 1.0;
pub const PAGER_VERTICAL_INTENT: f32 = crate::swipe_pager::CROSS_INTENT;

pub fn drag_bounds(home: usize, position: f32, pages: usize) -> (usize, usize) {
    let last = pages.saturating_sub(1);
    let lo = (home.saturating_sub(1) as f32)
        .min(position.floor())
        .max(0.0) as usize;
    let hi = ((home + 1).min(last) as f32)
        .max(position.ceil())
        .min(last as f32) as usize;
    (lo, hi)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwipeOutcome {
    pub target: Option<usize>,
    pub detent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pages {
    home: usize,
    lo: usize,
    hi: usize,
    detent: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pager {
    profile: Option<ProfileId>,
    swipe: SwipePager,
    pages: Option<Pages>,
    index: usize,
    wheel: WheelBurst,
    own_switch: Option<ProfileId>,
}

impl Default for Pager {
    fn default() -> Self {
        Pager {
            profile: None,
            swipe: SwipePager::new(TRACKING_SCALE, 0.0),
            pages: None,
            index: 0,
            wheel: WheelBurst::default(),
            own_switch: None,
        }
    }
}

impl Pager {
    pub fn sync(&mut self, profile: &ProfileId, index: Option<usize>, now: Instant) -> f32 {
        let Some(index) = index else {
            self.index = 0;
            self.profile = Some(profile.clone());
            self.swipe.drop_gesture();
            self.pages = None;
            self.swipe.place(0.0);
            return 0.0;
        };
        self.index = index;
        if self.profile.as_ref() != Some(profile) {
            let ours = self.own_switch.as_ref() == Some(profile);
            self.own_switch = None;
            self.profile = Some(profile.clone());
            if !ours {
                self.swipe.drop_gesture();
                self.pages = None;
                self.swipe.place(index as f32);
            }
        }
        if self.swipe.idle() && (self.swipe.last_position() - index as f32).abs() > REST {
            self.swipe.place(index as f32);
        }
        self.position(now)
    }

    pub fn position(&mut self, now: Instant) -> f32 {
        self.swipe.position(now)
    }

    pub fn moving(&self) -> bool {
        self.swipe.moving()
    }

    pub fn tracking(&self) -> bool {
        self.swipe.decided()
    }

    pub fn engaged(&self) -> bool {
        self.swipe.engaged()
    }

    pub fn animating(&self) -> bool {
        self.swipe.animating()
    }

    pub fn swallows_momentum(&self) -> bool {
        self.swipe.swallows_momentum()
    }

    pub fn momentum_ended(&mut self) {
        self.swipe.momentum_ended();
    }

    pub fn page_to(&mut self, profile: &ProfileId, index: usize, now: Instant, animate: bool) {
        self.position(now);
        self.swipe.drop_gesture();
        self.pages = None;
        self.own_switch = Some(profile.clone());
        if animate {
            let velocity = self.swipe.settle_velocity(now);
            self.swipe.settle_to(index as f32, velocity, now);
        } else {
            self.swipe.place(index as f32);
        }
    }

    pub fn swipe(
        &mut self,
        phase: Phase,
        dx: f32,
        dy: f32,
        width: f32,
        pages: usize,
        now: Instant,
    ) -> SwipeOutcome {
        self.swipe_at(phase, dx, dy, width, pages, now, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn swipe_at(
        &mut self,
        phase: Phase,
        dx: f32,
        dy: f32,
        width: f32,
        pages: usize,
        now: Instant,
        event_time: Option<Duration>,
    ) -> SwipeOutcome {
        let none = SwipeOutcome::default();
        if width <= 0.0 || pages < 2 {
            return none;
        }
        let rest = self.index as f32;
        match phase {
            Phase::Prepare => {
                self.swipe.prepare(now);
                none
            }
            Phase::Started => {
                let position = self.position(now);
                let home = self.index.min(pages - 1);
                let (lo, hi) = drag_bounds(home, position, pages);
                self.swipe.begin(lo as f32, hi as f32, now, event_time);
                self.pages = Some(Pages {
                    home,
                    lo,
                    hi,
                    detent: (position.round().max(lo as f32) as usize).min(hi),
                });
                self.track(dx, dy, width, now, event_time)
            }
            Phase::Moved => self.track(dx, dy, width, now, event_time),
            Phase::Ended | Phase::Cancelled => {
                let Some(release) = self.swipe.end(dx, dy, width, rest, now) else {
                    return none;
                };
                let home = self.pages.take().map_or(self.index, |pages| pages.home);
                let target = if phase == Phase::Cancelled {
                    home
                } else {
                    release_target(release.position, release.velocity, home, pages)
                };
                self.swipe.land(target as f32, release, width, now);
                SwipeOutcome {
                    target: Some(target),
                    detent: false,
                }
            }
        }
    }

    fn track(
        &mut self,
        dx: f32,
        dy: f32,
        width: f32,
        now: Instant,
        event_time: Option<Duration>,
    ) -> SwipeOutcome {
        let none = SwipeOutcome::default();
        match self.swipe.step(dx, dy, width, now, event_time) {
            Track::Waiting => none,
            Track::Rejected => {
                self.pages = None;
                self.swipe.abandon(self.index as f32, now);
                none
            }
            Track::Moved(position) => {
                let Some(pages) = self.pages.as_mut() else {
                    return none;
                };
                let nearest = (position.round().max(pages.lo as f32) as usize).min(pages.hi);
                let detent = nearest != pages.detent;
                pages.detent = nearest;
                SwipeOutcome {
                    target: None,
                    detent,
                }
            }
        }
    }

    pub fn note_switch(&mut self, profile: &ProfileId) {
        self.own_switch = Some(profile.clone());
    }

    pub fn wheel(&mut self, dx: f32, lines: bool, now: Instant) -> Option<i32> {
        let threshold = if lines {
            WHEEL_LINE_THRESHOLD
        } else {
            WHEEL_THRESHOLD
        };
        self.wheel.read(dx, threshold, now)
    }
}

thread_local! {
    static PAGERS: RefCell<HashMap<String, Pager>> = RefCell::new(HashMap::new());
}

pub fn with_pager<R>(window: &str, f: impl FnOnce(&mut Pager) -> R) -> R {
    PAGERS.with(|pagers| {
        let mut pagers = pagers.borrow_mut();
        f(pagers.entry(window.to_owned()).or_default())
    })
}

pub fn tint_between(order: &[ProfileId], position: f32) -> Option<(ProfileId, ProfileId, f32)> {
    let last = order.len().checked_sub(1)?;
    let at = position.clamp(0.0, last as f32);
    let below = at.floor();
    let fraction = at - below;
    let lower = below as usize;
    let page = |index: usize| order.get(index.min(last)).cloned();
    if fraction < REST {
        let only = page(lower)?;
        Some((only.clone(), only, 0.0))
    } else if fraction > 1.0 - REST {
        let only = page(lower + 1)?;
        Some((only.clone(), only, 0.0))
    } else {
        Some((page(lower)?, page(lower + 1)?, fraction))
    }
}

pub fn paging(window: &str) -> bool {
    PAGERS.with(|pagers| pagers.borrow().get(window).is_some_and(Pager::moving))
}

pub fn pager_position(window: &str, now: Instant) -> Option<f32> {
    PAGERS.with(|pagers| {
        pagers
            .borrow_mut()
            .get_mut(window)
            .filter(|pager| pager.moving())
            .map(|pager| pager.position(now))
    })
}

pub(crate) fn forget_window(window: &str) {
    PAGERS.with(|pagers| crate::window::forget::drop_window_keys(&mut pagers.borrow_mut(), window));
}

#[cfg(test)]
pub(crate) fn kept_for(window: &str) -> Vec<(&'static str, usize)> {
    vec![(
        "pager::PAGERS",
        PAGERS.with(|pagers| crate::window::forget::count_window_keys(&pagers.borrow(), window)),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backdrop_blends_the_two_pages_either_side_of_the_pager() {
        let order: Vec<ProfileId> = ["a", "b", "c"].into_iter().map(ProfileId::new).collect();
        let (a, b, c) = (order[0].clone(), order[1].clone(), order[2].clone());
        assert_eq!(tint_between(&order, 1.0), Some((b.clone(), b.clone(), 0.0)));
        assert_eq!(
            tint_between(&order, 1.25),
            Some((b.clone(), c.clone(), 0.25))
        );
        assert_eq!(tint_between(&order, 0.5), Some((a.clone(), b.clone(), 0.5)));
        assert_eq!(
            tint_between(&order, -0.2),
            Some((a.clone(), a.clone(), 0.0))
        );
        assert_eq!(tint_between(&order, 2.3), Some((c.clone(), c, 0.0)));
        assert_eq!(
            tint_between(&order, 0.2),
            Some((a, b, 0.2)),
            "a jump across a page starts from the page it left, not from the target's neighbour"
        );
        assert_eq!(tint_between(&[], 0.5), None);
    }

    #[test]
    fn the_rubber_band_follows_dias_curve() {
        assert_eq!(rubber_band(0.0), 0.0);
        let at = rubber_band(255.0);
        assert!((at - 255.0 * (1.0 - 1.0 / 1.15)).abs() < 1e-3);
        assert!(rubber_band(10_000.0) < 255.0);
        assert_eq!(banded(-0.0, 100.0), 0.0);
        assert!(banded(150.0, 100.0) < 150.0);
    }

    #[test]
    fn a_fast_release_goes_to_the_next_page_and_a_slow_one_to_the_nearest() {
        assert_eq!(release_target(1.2, 6.0, 1, 4), 2);
        assert_eq!(release_target(1.8, -6.0, 1, 4), 1);
        assert_eq!(release_target(1.4, 1.0, 1, 4), 1);
        assert_eq!(release_target(1.6, 1.0, 1, 4), 2);
    }

    #[test]
    fn a_release_moves_at_most_one_page_from_where_it_began() {
        assert_eq!(release_target(2.7, 100.0, 1, 4), 2);
        assert_eq!(release_target(-0.4, -100.0, 0, 4), 0);
        assert_eq!(release_target(3.3, 100.0, 3, 4), 3);
    }

    #[test]
    fn a_release_after_profiles_were_deleted_mid_swipe_lands_on_the_last_page() {
        assert_eq!(release_target(4.6, 100.0, 5, 2), 1);
        assert_eq!(release_target(0.2, -100.0, 7, 3), 1);
        assert_eq!(release_target(0.0, 0.0, 3, 1), 0);
    }

    #[test]
    fn the_settle_is_critically_damped_and_done_in_a_quarter_second() {
        let (start, _) = critically_damped(0.0, 1.0, 0.0, 0.0);
        assert_eq!(start, 0.0);
        let mut last = 0.0;
        for step in 1..=25 {
            let (x, _) = critically_damped(0.0, 1.0, 0.0, step as f32 * 0.01);
            assert!(x >= last && x <= 1.0 + 1e-6);
            last = x;
        }
        assert!(1.0 - critically_damped(0.0, 1.0, 0.0, 0.25).0 < 0.02);
        assert!(1.0 - critically_damped(0.0, 1.0, 0.0, 0.4).0 < 0.001);
    }

    #[test]
    fn tracking_moves_at_half_the_scroll_distance() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        let profile = ProfileId::new("a");
        pager.sync(&profile, Some(1), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 3, now);
        pager.swipe(Phase::Moved, -40.0, 0.0, 200.0, 3, now);
        assert!((pager.position(now) - 1.1).abs() < 1e-5);
        let outcome = pager.swipe(
            Phase::Ended,
            0.0,
            0.0,
            200.0,
            3,
            now + Duration::from_millis(16),
        );
        assert_eq!(outcome.target, Some(1));
        assert!(pager.moving());
        assert!(pager.swallows_momentum());
    }

    #[test]
    fn the_start_waits_for_a_dominant_horizontal_motion() {
        assert_eq!(start_gate(0.0, 0.0), Gate::Wait);
        assert_eq!(start_gate(3.0, 5.0), Gate::Wait);
        assert_eq!(start_gate(6.0, 3.0), Gate::Track);
        assert_eq!(start_gate(2.0, 12.0), Gate::Reject);
        assert_eq!(start_gate(7.0, 12.0), Gate::Wait);
    }

    #[test]
    fn release_velocity_reads_the_event_timestamps_not_the_handling_time() {
        let now = crate::sidebar::motion_clock::now();
        let ms = Duration::from_millis;
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(1), now);
        pager.swipe_at(Phase::Started, 0.0, 0.0, 200.0, 3, now, Some(ms(1000)));
        pager.swipe_at(Phase::Moved, -10.0, 0.0, 200.0, 3, now, Some(ms(1008)));
        pager.swipe_at(Phase::Moved, -10.0, 0.0, 200.0, 3, now, Some(ms(1016)));
        pager.swipe_at(Phase::Moved, -10.0, 0.0, 200.0, 3, now, None);
        pager.swipe_at(Phase::Moved, -10.0, 0.0, 200.0, 3, now, Some(ms(1032)));
        let velocity = pager.swipe.tracked_velocity();
        assert!((velocity - 30.0 * 0.5 / 0.024).abs() < 1e-2);
        assert_eq!(sample_velocity(&[(ms(5), 0.0), (ms(5), 40.0)]), 0.0);
        assert_eq!(sample_velocity(&[(ms(5), 40.0)]), 0.0);
        assert!((sample_velocity(&[(ms(0), 0.0), (ms(2), 10.0)]) - 5000.0).abs() < 1e-2);
    }

    #[test]
    fn vertical_gestures_never_page() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 3, now);
        pager.swipe(Phase::Moved, -2.0, -30.0, 200.0, 3, now);
        pager.swipe(Phase::Moved, -80.0, 0.0, 200.0, 3, now);
        assert_eq!(pager.position(now), 0.0);
        assert_eq!(
            pager.swipe(Phase::Ended, 0.0, 0.0, 200.0, 3, now).target,
            None
        );
    }

    #[test]
    fn a_slight_vertical_start_still_pages_once_horizontal_wins() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 3, now);
        pager.swipe(Phase::Moved, -1.0, -2.0, 200.0, 3, now);
        assert!(!pager.tracking());
        pager.swipe(Phase::Moved, -40.0, 0.0, 200.0, 3, now);
        assert!(pager.tracking());
        assert!((pager.position(now) - 41.0 * 0.5 / 200.0).abs() < 1e-5);
    }

    #[test]
    fn dragging_stops_one_page_away_with_a_rubber_band() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 4, now);
        let mut detents = 0;
        for _ in 0..20 {
            if pager.swipe(Phase::Moved, -100.0, 0.0, 200.0, 4, now).detent {
                detents += 1;
            }
        }
        let position = pager.position(now);
        assert!(position > 1.0 && position < 2.0);
        assert_eq!(detents, 1);
    }

    #[test]
    fn a_finger_down_holds_a_settling_page_and_lifting_resettles_it() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        pager.page_to(&ProfileId::new("b"), 1, now, true);
        pager.sync(&ProfileId::new("b"), Some(1), now);
        let later = now + Duration::from_millis(40);
        pager.swipe(Phase::Prepare, 0.0, 0.0, 200.0, 3, later);
        pager.sync(&ProfileId::new("b"), Some(1), later);
        let held = pager.position(later);
        assert!(held < 1.0);
        assert_eq!(pager.position(later + Duration::from_millis(100)), held);
        pager.swipe(Phase::Ended, 0.0, 0.0, 200.0, 3, later);
        assert_eq!(pager.position(later + Duration::from_millis(600)), 1.0);
    }

    #[test]
    fn momentum_after_the_lift_is_ignored() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 3, now);
        pager.swipe(Phase::Ended, 0.0, 0.0, 200.0, 3, now);
        assert_eq!(
            pager.swipe(Phase::Moved, -80.0, 0.0, 200.0, 3, now).target,
            None
        );
        assert_eq!(pager.position(now), 0.0);
    }

    #[test]
    fn a_gesture_that_ends_outside_the_sidebar_still_settles_on_a_page() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        let a = ProfileId::new("a");
        pager.sync(&a, Some(1), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 200.0, 3, now);
        pager.swipe(Phase::Moved, 60.0, 0.0, 200.0, 3, now);
        assert!(pager.engaged());
        let stuck = pager.sync(&a, Some(1), now + Duration::from_secs(2));
        assert!((stuck - 1.0).abs() > 0.05, "{stuck}");
        let phase =
            stray_phase(gpui::ScrollPhase::Ended, gpui::TouchPhase::Moved).expect("an end phase");
        let at = now + Duration::from_secs(2);
        let outcome = pager.swipe(phase, 0.0, 0.0, 200.0, 3, at);
        assert_eq!(outcome.target, Some(1));
        assert!(!pager.engaged());
        let settled = pager.sync(&a, Some(1), at + Duration::from_millis(800));
        assert_eq!(settled, 1.0);
        assert!(!pager.moving());
    }

    #[test]
    fn a_new_gesture_elsewhere_releases_a_held_page() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        let a = ProfileId::new("a");
        let b = ProfileId::new("b");
        pager.sync(&a, Some(0), now);
        pager.page_to(&b, 1, now, true);
        pager.sync(&b, Some(1), now);
        let later = now + Duration::from_millis(40);
        pager.swipe(Phase::Prepare, 0.0, 0.0, 200.0, 3, later);
        assert!(pager.engaged());
        let phase =
            stray_phase(gpui::ScrollPhase::Began, gpui::TouchPhase::Started).expect("a release");
        pager.swipe(phase, 0.0, 0.0, 200.0, 3, later);
        assert!(!pager.engaged());
        assert_eq!(
            pager.sync(&b, Some(1), later + Duration::from_millis(800)),
            1.0
        );
        assert_eq!(
            stray_phase(gpui::ScrollPhase::None, gpui::TouchPhase::Moved),
            None
        );
    }

    #[test]
    fn a_wheel_burst_pages_once_then_cools_down() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        assert_eq!(pager.wheel(-0.6, false, now), None);
        assert_eq!(
            pager.wheel(-0.6, false, now + Duration::from_millis(20)),
            Some(1)
        );
        assert_eq!(
            pager.wheel(-5.0, false, now + Duration::from_millis(100)),
            None
        );
        assert_eq!(
            pager.wheel(3.0, false, now + Duration::from_millis(400)),
            Some(-1)
        );
    }

    #[test]
    fn every_notch_of_a_slow_horizontal_wheel_pages() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        for (i, step) in [1, 1, -1].into_iter().enumerate() {
            let at = now + Duration::from_millis(600 * i as u64);
            assert_eq!(
                pager.wheel(-step as f32, true, at),
                Some(step),
                "notch {i}, 600 ms after the last, pages on its own"
            );
        }
        let fast = now + Duration::from_secs(5);
        assert_eq!(pager.wheel(-1.0, true, fast), Some(1));
        for ms in [16, 32, 48, 64] {
            assert_eq!(
                pager.wheel(-1.0, true, fast + Duration::from_millis(ms)),
                None,
                "a fast spin pages once, then cools down"
            );
        }
    }

    #[test]
    fn an_outside_switch_jumps_and_our_own_switch_slides() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        let a = ProfileId::new("a");
        let b = ProfileId::new("b");
        let c = ProfileId::new("c");
        pager.sync(&a, Some(0), now);
        assert_eq!(pager.sync(&c, Some(2), now), 2.0);
        assert!(!pager.moving());
        pager.page_to(&b, 1, now, true);
        assert_eq!(pager.sync(&b, Some(1), now), 2.0);
        assert!(pager.moving());
        let later = now + Duration::from_millis(600);
        assert_eq!(pager.sync(&b, Some(1), later), 1.0);
        assert!(!pager.moving());
    }

    #[test]
    fn a_batch_release_then_catch_keeps_a_finite_position_between_pages() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        let a = ProfileId::new("a");
        let b = ProfileId::new("b");
        pager.sync(&a, Some(0), now);
        pager.swipe(Phase::Started, 0.0, 0.0, 233.0, 4, now);
        let mut at = now;
        for dx in [-80.0, -80.0, -60.0] {
            at += Duration::from_millis(8);
            pager.swipe(Phase::Moved, dx, 0.0, 233.0, 4, at);
        }
        let now = at + Duration::from_millis(8);
        let outcome = pager.swipe(Phase::Ended, 0.0, 0.0, 233.0, 4, now);
        assert_eq!(outcome.target, Some(1));
        pager.note_switch(&b);
        pager.swipe(Phase::Prepare, 0.0, 0.0, 233.0, 4, now);
        let held = pager.sync(&b, Some(1), now);
        assert!(held.is_finite() && held > 0.0 && held < 1.0, "{held}");
    }

    #[test]
    fn a_burst_of_events_arriving_together_does_not_fling_the_page() {
        let now = crate::sidebar::motion_clock::now();
        let mut pager = Pager::default();
        pager.sync(&ProfileId::new("a"), Some(0), now);
        let mut stamp = Duration::from_secs(10);
        pager.swipe_at(Phase::Started, 0.0, 0.0, 233.0, 4, now, Some(stamp));
        let mut at = now;
        for _ in 0..3 {
            at += Duration::from_micros(20);
            stamp += Duration::from_millis(16);
            pager.swipe_at(Phase::Moved, -70.0, 0.0, 233.0, 4, at, Some(stamp));
        }
        pager.swipe_at(Phase::Ended, 0.0, 0.0, 233.0, 4, at, Some(stamp));
        let later = at + Duration::from_millis(30);
        let position = pager.position(later);
        assert!((0.0..=1.2).contains(&position), "{position}");
    }
}
