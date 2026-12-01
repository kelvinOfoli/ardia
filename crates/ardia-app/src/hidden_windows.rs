use std::collections::{HashMap, HashSet};
use std::sync::Weak;
use std::time::{Duration, Instant};

use ardia_engine::{EngineProfileId, EngineTabId, EngineWindowId};

use crate::coordinator::AppCoordinator;

pub const FIRST_RETRY: Duration = Duration::from_secs(1);
pub const LONGEST_RETRY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Purpose {
    Offscreen,
    Blocker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Reserved(u32),
    Idle,
    Closing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    CloseTabs(Vec<EngineTabId>),
    CloseWindow(EngineWindowId),
}

impl Ask {
    fn items(&self) -> u64 {
        match self {
            Ask::CloseTabs(tabs) => tabs.len() as u64,
            Ask::CloseWindow(_) => 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Hidden {
    pub profile: EngineProfileId,
    pub purpose: Purpose,
    pub state: State,
    pub tabs: HashSet<EngineTabId>,
    next_ask: Option<Instant>,
    wait: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Closed,
    Moved,
    Unconfirmed(EngineTabId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabOut {
    pub left: Left,
    pub asked: bool,
    pub purpose: Purpose,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone {
    pub profile: EngineProfileId,
    pub purpose: Purpose,
    pub asked: bool,
    pub last_of_profile: bool,
}

#[derive(Default)]
pub struct HiddenWindows {
    windows: HashMap<EngineWindowId, Hidden>,
    asked: HashSet<(EngineWindowId, EngineTabId)>,
    will_close: HashSet<EngineTabId>,
    cleanup_wanted: bool,
    armed: Option<(Instant, u64)>,
    generation: u64,
    timers_off: bool,
    paused: bool,
}

impl HiddenWindows {
    pub fn get(&self, window: EngineWindowId) -> Option<&Hidden> {
        self.windows.get(&window)
    }

    pub fn state(&self, window: EngineWindowId) -> Option<State> {
        self.windows.get(&window).map(|hidden| hidden.state)
    }

    pub fn usable(&self, profile: EngineProfileId, purpose: Purpose) -> Option<EngineWindowId> {
        self.windows
            .iter()
            .filter(|(_, hidden)| {
                hidden.profile == profile
                    && hidden.purpose == purpose
                    && hidden.state != State::Closing
            })
            .map(|(window, _)| *window)
            .min_by_key(|window| window.get())
    }

    pub fn add(&mut self, window: EngineWindowId, profile: EngineProfileId, purpose: Purpose) {
        self.windows.entry(window).or_insert(Hidden {
            profile,
            purpose,
            state: State::Idle,
            tabs: HashSet::new(),
            next_ask: None,
            wait: FIRST_RETRY,
        });
    }

    pub fn reserve(&mut self, window: EngineWindowId) -> bool {
        let Some(hidden) = self.windows.get_mut(&window) else {
            return false;
        };
        hidden.state = match hidden.state {
            State::Idle => State::Reserved(1),
            State::Reserved(held) => State::Reserved(held + 1),
            State::Closing => return false,
        };
        true
    }

    pub fn unreserve(&mut self, window: EngineWindowId) -> Option<Purpose> {
        let hidden = self.windows.get_mut(&window)?;
        let State::Reserved(held) = hidden.state else {
            return None;
        };
        if held > 1 {
            hidden.state = State::Reserved(held - 1);
            return None;
        }
        hidden.state = State::Idle;
        Some(hidden.purpose)
    }

    pub fn idle_and_empty(&self, window: EngineWindowId) -> bool {
        self.windows
            .get(&window)
            .is_some_and(|hidden| hidden.state == State::Idle && hidden.tabs.is_empty())
    }

    pub fn tab_in(&mut self, window: EngineWindowId, tab: EngineTabId) -> bool {
        let Some(hidden) = self.windows.get_mut(&window) else {
            return false;
        };
        hidden.tabs.insert(tab);
        true
    }

    pub fn tab_will_close(&mut self, tab: EngineTabId) {
        if self
            .windows
            .values()
            .any(|hidden| hidden.tabs.contains(&tab))
        {
            self.will_close.insert(tab);
        }
    }

    pub fn tab_out(
        &mut self,
        window: EngineWindowId,
        tab: EngineTabId,
        now: Instant,
    ) -> (Option<TabOut>, Vec<Ask>) {
        let closed = self.will_close.remove(&tab);
        let asked = self.asked.remove(&(window, tab));
        let Some(hidden) = self.windows.get_mut(&window) else {
            return (None, Vec::new());
        };
        if !hidden.tabs.remove(&tab) {
            return (None, Vec::new());
        }
        let out = TabOut {
            left: if closed { Left::Closed } else { Left::Moved },
            asked,
            purpose: hidden.purpose,
        };
        let mut asks = Vec::new();
        if hidden.state == State::Closing && hidden.tabs.is_empty() {
            hidden.next_ask = Some(now + hidden.wait);
            asks.push(Ask::CloseWindow(window));
        }
        asks.extend(self.close_if_idle_and_empty(window, now));
        (Some(out), asks)
    }

    fn close_if_idle_and_empty(&mut self, window: EngineWindowId, now: Instant) -> Vec<Ask> {
        if self.idle_and_empty(window) {
            return self.close(window, now);
        }
        Vec::new()
    }

    pub fn close(&mut self, window: EngineWindowId, now: Instant) -> Vec<Ask> {
        let Some(hidden) = self.windows.get_mut(&window) else {
            return Vec::new();
        };
        if matches!(hidden.state, State::Reserved(_)) {
            return Vec::new();
        }
        hidden.state = State::Closing;
        hidden.wait = FIRST_RETRY;
        hidden.next_ask = Some(now + FIRST_RETRY);
        let hidden = hidden.clone();
        vec![Self::ask_for(window, &hidden, &mut self.asked)]
    }

    fn ask_for(
        window: EngineWindowId,
        hidden: &Hidden,
        asked: &mut HashSet<(EngineWindowId, EngineTabId)>,
    ) -> Ask {
        if hidden.tabs.is_empty() {
            return Ask::CloseWindow(window);
        }
        let mut tabs: Vec<EngineTabId> = hidden.tabs.iter().copied().collect();
        tabs.sort_by_key(|tab| tab.get());
        asked.extend(tabs.iter().map(|tab| (window, *tab)));
        Ask::CloseTabs(tabs)
    }

    pub fn closed(&mut self, window: EngineWindowId) -> Option<Gone> {
        let hidden = self.windows.remove(&window)?;
        self.asked.retain(|(owner, _)| *owner != window);
        for tab in &hidden.tabs {
            self.will_close.remove(tab);
        }
        let last_of_profile = !self
            .windows
            .values()
            .any(|other| other.profile == hidden.profile);
        Some(Gone {
            profile: hidden.profile,
            purpose: hidden.purpose,
            asked: hidden.state == State::Closing,
            last_of_profile,
        })
    }

    pub fn due(&mut self, now: Instant) -> Vec<(Purpose, Ask)> {
        if self.paused {
            return Vec::new();
        }
        let mut asks = Vec::new();
        let mut windows: Vec<EngineWindowId> = self.windows.keys().copied().collect();
        windows.sort_by_key(|window| window.get());
        for window in windows {
            let Some(hidden) = self.windows.get_mut(&window) else {
                continue;
            };
            if hidden.state != State::Closing || hidden.next_ask.is_some_and(|at| at > now) {
                continue;
            }
            hidden.wait = (hidden.wait * 2).min(LONGEST_RETRY);
            hidden.next_ask = Some(now + hidden.wait);
            let hidden = hidden.clone();
            asks.push((
                hidden.purpose,
                Self::ask_for(window, &hidden, &mut self.asked),
            ));
        }
        asks
    }

    pub fn hurry(&mut self, now: Instant) {
        for hidden in self.windows.values_mut() {
            if hidden.state == State::Closing {
                hidden.wait = FIRST_RETRY;
                hidden.next_ask = Some(now);
            }
        }
    }

    pub fn listed(
        &mut self,
        window: EngineWindowId,
        tabs: &[EngineTabId],
        now: Instant,
    ) -> (Vec<TabOut>, Vec<Ask>) {
        let Some(hidden) = self.windows.get_mut(&window) else {
            return (Vec::new(), Vec::new());
        };
        let listed: HashSet<EngineTabId> = tabs.iter().copied().collect();
        let gone: Vec<EngineTabId> = hidden.tabs.difference(&listed).copied().collect();
        let purpose = hidden.purpose;
        hidden.tabs = listed;
        let mut asks = Vec::new();
        if hidden.state == State::Closing && hidden.tabs.is_empty() && !gone.is_empty() {
            hidden.next_ask = Some(now + hidden.wait);
            asks.push(Ask::CloseWindow(window));
        }
        let outs = gone
            .into_iter()
            .map(|tab| {
                let asked = self.asked.remove(&(window, tab));
                let closed = self.will_close.remove(&tab);
                TabOut {
                    left: if closed {
                        Left::Closed
                    } else {
                        Left::Unconfirmed(tab)
                    },
                    asked,
                    purpose,
                }
            })
            .collect();
        asks.extend(self.close_if_idle_and_empty(window, now));
        (outs, asks)
    }

    pub fn next_due(&self) -> Option<Instant> {
        if self.paused {
            return None;
        }
        self.windows
            .values()
            .filter(|hidden| hidden.state == State::Closing)
            .filter_map(|hidden| hidden.next_ask)
            .min()
    }

    pub fn profile_busy(&self, profile: EngineProfileId) -> bool {
        self.windows
            .values()
            .any(|hidden| hidden.profile == profile)
    }

    pub fn windows_of(
        &self,
        profile: Option<EngineProfileId>,
        purpose: Option<Purpose>,
    ) -> Vec<EngineWindowId> {
        let mut found: Vec<EngineWindowId> = self
            .windows
            .iter()
            .filter(|(_, hidden)| {
                profile.is_none_or(|profile| hidden.profile == profile)
                    && purpose.is_none_or(|purpose| hidden.purpose == purpose)
            })
            .map(|(window, _)| *window)
            .collect();
        found.sort_by_key(|window| window.get());
        found
    }

    fn arm(&mut self, at: Instant) -> Option<u64> {
        if self.timers_off || self.armed.is_some_and(|(armed, _)| armed <= at) {
            return None;
        }
        self.generation += 1;
        self.armed = Some((at, self.generation));
        Some(self.generation)
    }

    fn fire(&mut self, generation: u64) -> bool {
        if self.armed.is_some_and(|(_, armed)| armed == generation) {
            self.armed = None;
            return true;
        }
        false
    }
}

pub struct HiddenReservation {
    coordinator: Weak<AppCoordinator>,
    pub window: EngineWindowId,
}

impl Drop for HiddenReservation {
    fn drop(&mut self) {
        if let Some(c) = self.coordinator.upgrade() {
            c.hidden_reservation_ended(self.window);
        }
    }
}

fn add(field: &'static str, by: u64) {
    if by == 0 {
        return;
    }
    let consent = ardia_telemetry::counts::consent_in_scope();
    ardia_telemetry::counts::add_for(consent.as_ref(), field, by);
}

fn confirmed(engine: &dyn ardia_engine::BrowserEngine, out: TabOut) -> TabOut {
    let Left::Unconfirmed(tab) = out.left else {
        return out;
    };
    let left = match engine.tab_info(tab) {
        Err(problem) if problem.is_gone() => Left::Closed,
        Ok(info) if info.closed => Left::Closed,
        Ok(_) => Left::Moved,
        Err(_) => Left::Unconfirmed(tab),
    };
    TabOut { left, ..out }
}

fn count_tab_out(out: TabOut) {
    match (out.purpose, out.left) {
        (Purpose::Offscreen, Left::Closed) if out.asked => add("cli_offscreen_tabs_closed", 1),
        (Purpose::Offscreen, Left::Moved) => add("cli_offscreen_tabs_moved_out", 1),
        _ => {}
    }
}

impl AppCoordinator {
    pub(crate) fn hidden<R>(&self, run: impl FnOnce(&mut HiddenWindows) -> R) -> R {
        run(&mut self.bridge.lock().hidden)
    }

    pub fn hidden_state(&self, window: EngineWindowId) -> Option<State> {
        self.hidden(|book| book.state(window))
    }

    pub fn set_hidden_timers(&self, on: bool) {
        self.hidden(|book| {
            book.timers_off = !on;
            book.armed = None;
        });
    }

    #[cfg(test)]
    pub(crate) fn hidden_window(
        &self,
        profile: EngineProfileId,
        purpose: Purpose,
        create: impl FnOnce() -> Option<EngineWindowId>,
        configure: impl FnOnce(EngineWindowId) -> bool,
    ) -> Option<EngineWindowId> {
        if let Some(window) = self.hidden(|book| book.usable(profile, purpose)) {
            return Some(window);
        }
        let window = create()?;
        self.hidden(|book| book.add(window, profile, purpose));
        if !configure(window) {
            self.close_hidden(window);
            return None;
        }
        Some(window)
    }

    pub(crate) fn reserve_hidden(
        &self,
        profile: EngineProfileId,
        purpose: Purpose,
        create: impl FnOnce() -> Option<EngineWindowId>,
        configure: impl FnOnce(EngineWindowId) -> bool,
    ) -> Option<HiddenReservation> {
        if let Some(window) = self.hidden(|book| {
            let window = book.usable(profile, purpose)?;
            book.reserve(window).then_some(window)
        }) {
            return Some(HiddenReservation {
                coordinator: self.weak(),
                window,
            });
        }
        let window = create()?;
        self.hidden(|book| {
            book.add(window, profile, purpose);
            book.reserve(window)
        });
        let reservation = HiddenReservation {
            coordinator: self.weak(),
            window,
        };
        if !configure(window) {
            drop(reservation);
            return None;
        }
        Some(reservation)
    }

    fn hidden_reservation_ended(&self, window: EngineWindowId) {
        let Some(purpose) = self.hidden(|book| book.unreserve(window)) else {
            return;
        };
        let cleaning = purpose == Purpose::Offscreen
            && self.hidden(|book| book.cleanup_wanted)
            && self.feed.control_idle_for().is_some();
        if cleaning {
            self.close_hidden(window);
        } else {
            self.close_hidden_if_idle_and_empty(window);
        }
    }

    pub(crate) fn hidden_tab_added(&self, window: EngineWindowId, tab: EngineTabId) {
        self.hidden(|book| book.tab_in(window, tab));
    }

    pub(crate) fn close_hidden(&self, window: EngineWindowId) {
        let asks = self.hidden(|book| book.close(window, Instant::now()));
        self.ask_engine(asks);
    }

    pub(crate) fn close_hidden_if_idle_and_empty(&self, window: EngineWindowId) {
        if self.hidden(|book| book.idle_and_empty(window)) {
            self.close_hidden(window);
        }
    }

    pub fn begin_offscreen_cleanup(&self) {
        let now = Instant::now();
        let asks = self.hidden(|book| {
            book.cleanup_wanted = true;
            book.windows_of(None, Some(Purpose::Offscreen))
                .into_iter()
                .flat_map(|window| book.close(window, now))
                .collect::<Vec<Ask>>()
        });
        self.ask_engine(asks);
    }

    pub(crate) fn hidden_profile_busy(&self, profile: EngineProfileId) -> bool {
        self.hidden(|book| book.profile_busy(profile))
    }

    pub(crate) fn release_hidden_of_profile(&self, profile: EngineProfileId) {
        for window in self.hidden(|book| book.windows_of(Some(profile), None)) {
            self.close_hidden_if_idle_and_empty(window);
        }
    }

    pub(crate) fn hidden_reconnected(&self) {
        self.hidden(|book| book.cleanup_wanted = false);
        self.relist_hidden_windows(false);
        let now = Instant::now();
        self.hidden(|book| book.hurry(now));
        self.tick_hidden_windows_at(now);
    }

    pub(crate) fn hidden_reconcile(&self) {
        self.relist_hidden_windows(true);
        self.tick_hidden_windows_at(Instant::now());
    }

    fn relist_hidden_windows(&self, trust_absence: bool) {
        let Some(engine) = self.engine() else {
            return;
        };
        let owned: Vec<(EngineWindowId, EngineProfileId)> = self.hidden(|book| {
            book.windows_of(None, None)
                .into_iter()
                .filter_map(|window| book.get(window).map(|hidden| (window, hidden.profile)))
                .collect()
        });
        for (window, profile) in owned {
            if trust_absence {
                match engine.window_info(window) {
                    Err(problem) if problem.is_gone() => {
                        self.hidden_window_closed(window);
                        continue;
                    }
                    Err(_) => continue,
                    Ok(_) => {}
                }
            }
            if let Ok(tabs) = engine.tabs_for_profile(window, profile) {
                let (outs, asks) = self.hidden(|book| book.listed(window, &tabs, Instant::now()));
                outs.into_iter()
                    .map(|out| confirmed(engine.as_ref(), out))
                    .for_each(count_tab_out);
                self.ask_engine(asks);
            }
        }
    }

    pub fn tick_hidden_windows_at(&self, now: Instant) {
        if self.is_shutting_down() {
            self.hidden(|book| book.paused = true);
            return;
        }
        let due = self.hidden(|book| book.due(now));
        add(
            "cli_offscreen_close_reasks",
            due.iter()
                .filter(|(purpose, _)| *purpose == Purpose::Offscreen)
                .map(|(_, ask)| ask.items())
                .sum(),
        );
        self.ask_engine(due.into_iter().map(|(_, ask)| ask).collect());
    }

    pub(crate) fn hidden_resume(&self) {
        let now = Instant::now();
        self.hidden(|book| {
            book.paused = false;
            book.hurry(now);
        });
        self.tick_hidden_windows_at(now);
    }

    pub(crate) fn hidden_tab_inserted(&self, window: EngineWindowId, tab: EngineTabId) {
        let closing = self
            .hidden(|book| book.tab_in(window, tab) && book.state(window) == Some(State::Closing));
        if closing {
            self.close_hidden(window);
        }
    }

    pub(crate) fn hidden_tab_will_close(&self, tab: EngineTabId) {
        self.hidden(|book| book.tab_will_close(tab));
    }

    pub(crate) fn hidden_tab_removed(&self, window: EngineWindowId, tab: EngineTabId) {
        let (out, asks) = self.hidden(|book| book.tab_out(window, tab, Instant::now()));
        if let Some(out) = out {
            count_tab_out(out);
        }
        self.ask_engine(asks);
    }

    pub(crate) fn hidden_window_closed(&self, window: EngineWindowId) {
        let Some(gone) = self.hidden(|book| book.closed(window)) else {
            return;
        };
        match gone.purpose {
            Purpose::Offscreen if gone.asked => add("cli_offscreen_windows_released", 1),
            Purpose::Blocker if gone.asked => add("content_blocker_windows_closed", 1),
            _ => {}
        }
        if gone.last_of_profile && !self.is_shutting_down() {
            self.post(|coordinator| {
                coordinator.release_unused_profiles(&coordinator.store().snapshot());
            });
        }
    }

    fn ask_engine(&self, asks: Vec<Ask>) {
        if self.is_shutting_down() {
            self.hidden(|book| book.paused = true);
            return;
        }
        if let (false, Some(engine)) = (asks.is_empty(), self.engine()) {
            for ask in asks {
                match ask {
                    Ask::CloseTabs(tabs) => {
                        for tab in tabs {
                            let _ = engine.close(tab);
                        }
                    }
                    Ask::CloseWindow(window) => {
                        let _ = engine.close_window(window);
                    }
                }
            }
        }
        self.arm_hidden_timer();
    }

    fn arm_hidden_timer(&self) {
        let Some(at) = self.hidden(|book| book.next_due()) else {
            return;
        };
        let Some(generation) = self.hidden(|book| book.arm(at)) else {
            return;
        };
        let weak = self.weak();
        let wait = at.saturating_duration_since(Instant::now());
        let consent = crate::counted::token();
        crate::request_ticket::under(None, || {
            self.spawn_under(consent, async move {
                let _ = crate::control_ops::targets::timer(wait).await;
                if let Some(coordinator) = weak.upgrade()
                    && coordinator.hidden(|book| book.fire(generation))
                {
                    coordinator.tick_hidden_windows_at(Instant::now());
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(raw: u64) -> EngineWindowId {
        EngineWindowId::from_raw(raw).expect("an id")
    }

    fn tab(raw: u64) -> EngineTabId {
        EngineTabId::from_raw(raw).expect("an id")
    }

    fn profile(raw: u64) -> EngineProfileId {
        EngineProfileId::from_raw(raw).expect("an id")
    }

    fn closing_with_tab() -> (HiddenWindows, Instant) {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        assert_eq!(
            book.close(window(1), now),
            vec![Ask::CloseTabs(vec![tab(7)])]
        );
        (book, now)
    }

    #[test]
    fn a_reserved_window_is_never_closed_and_is_reused_by_the_next_request() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        assert!(book.reserve(window(1)));
        assert!(book.close(window(1), now).is_empty());
        assert_eq!(book.usable(profile(1), Purpose::Offscreen), Some(window(1)));
        assert!(book.reserve(window(1)));
        assert_eq!(book.unreserve(window(1)), None);
        assert_eq!(book.unreserve(window(1)), Some(Purpose::Offscreen));
        assert_eq!(book.state(window(1)), Some(State::Idle));
    }

    #[test]
    fn a_closing_window_asks_its_tabs_then_itself_and_is_gone_only_on_its_event() {
        let (mut book, now) = closing_with_tab();
        assert_eq!(book.usable(profile(1), Purpose::Offscreen), None);
        book.tab_will_close(tab(7));
        let (out, asks) = book.tab_out(window(1), tab(7), now);
        assert_eq!(
            out,
            Some(TabOut {
                left: Left::Closed,
                asked: true,
                purpose: Purpose::Offscreen
            })
        );
        assert_eq!(asks, vec![Ask::CloseWindow(window(1))]);
        assert!(book.profile_busy(profile(1)), "asking isn't closing");
        let gone = book.closed(window(1)).expect("owned");
        assert!(gone.last_of_profile && gone.asked);
        assert!(!book.profile_busy(profile(1)));
    }

    #[test]
    fn a_tab_leaving_another_window_never_leaves_ours() {
        let (mut book, now) = closing_with_tab();
        let (out, asks) = book.tab_out(window(9), tab(7), now);
        assert_eq!(out, None);
        assert!(asks.is_empty());
        assert!(
            book.get(window(1))
                .is_some_and(|hidden| hidden.tabs.contains(&tab(7)))
        );
    }

    #[test]
    fn a_tab_moved_out_is_not_a_close() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        let (out, _) = book.tab_out(window(1), tab(7), now);
        assert_eq!(out.map(|out| out.left), Some(Left::Moved));
    }

    #[test]
    fn a_close_that_never_happens_is_asked_again_forever_on_a_growing_wait() {
        let (mut book, start) = closing_with_tab();
        assert!(book.due(start).is_empty(), "not before the first wait");
        let mut at = start;
        let mut waits = Vec::new();
        for _ in 0..40 {
            let next = book.next_due().expect("still closing");
            waits.push(next - at);
            at = next;
            assert_eq!(
                book.due(at),
                vec![(Purpose::Offscreen, Ask::CloseTabs(vec![tab(7)]))]
            );
        }
        assert_eq!(waits[0], FIRST_RETRY);
        assert_eq!(waits[1], FIRST_RETRY * 2);
        assert_eq!(*waits.last().expect("waits"), LONGEST_RETRY);
        assert!(book.next_due().is_some(), "there is no last try");
    }

    #[test]
    fn a_paused_book_asks_nothing_until_resumed() {
        let (mut book, start) = closing_with_tab();
        book.paused = true;
        assert!(book.due(start + LONGEST_RETRY).is_empty());
        assert_eq!(book.next_due(), None);
        book.paused = false;
        book.hurry(start);
        assert_eq!(book.due(start).len(), 1);
    }

    #[test]
    fn a_reconnect_asks_every_closing_window_again_at_once_and_keeps_what_was_asked() {
        let (mut book, start) = closing_with_tab();
        let later = start + Duration::from_millis(10);
        assert!(book.due(later).is_empty());
        book.hurry(later);
        assert_eq!(book.due(later).len(), 1);
        book.tab_will_close(tab(7));
        let (out, _) = book.tab_out(window(1), tab(7), later);
        assert!(out.is_some_and(|out| out.asked));
    }

    #[test]
    fn a_listing_without_a_tab_settles_it_and_closes_the_empty_window() {
        let (mut book, now) = closing_with_tab();
        let (outs, asks) = book.listed(window(1), &[], now);
        assert_eq!(outs.len(), 1);
        assert_eq!(
            outs[0].left,
            Left::Unconfirmed(tab(7)),
            "an asked tab missing from a listing may have moved; only the engine can confirm"
        );
        assert_eq!(asks, vec![Ask::CloseWindow(window(1))]);
        assert_eq!(
            book.state(window(1)),
            Some(State::Closing),
            "only WindowClosed ends it"
        );
    }

    #[test]
    fn an_idle_window_left_empty_by_a_removal_or_a_listing_closes() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        book.add(window(2), profile(1), Purpose::Offscreen);
        book.tab_in(window(2), tab(8));
        assert_eq!(book.state(window(1)), Some(State::Idle));
        let (_, asks) = book.tab_out(window(1), tab(7), now);
        assert_eq!(asks, vec![Ask::CloseWindow(window(1))]);
        assert_eq!(book.state(window(1)), Some(State::Closing));
        let (_, asks) = book.listed(window(2), &[], now);
        assert_eq!(asks, vec![Ask::CloseWindow(window(2))]);
        assert_eq!(book.state(window(2)), Some(State::Closing));
        book.add(window(3), profile(1), Purpose::Offscreen);
        assert!(book.reserve(window(3)));
        book.tab_in(window(3), tab(9));
        let (_, asks) = book.tab_out(window(3), tab(9), now);
        assert!(asks.is_empty(), "a reserved window waits for its request");
        assert_eq!(book.state(window(3)), Some(State::Reserved(1)));
    }

    #[test]
    fn a_tab_missing_from_a_listing_counts_closed_or_moved_only_as_the_engine_confirms() {
        use ardia_engine::BrowserEngine;
        let world = crate::tab_lifecycle::tests::World::new(1);
        let live = world.app.engine_tab(&world.hidden[0]).expect("a page");
        let unconfirmed = |tab| TabOut {
            left: Left::Unconfirmed(tab),
            asked: true,
            purpose: Purpose::Offscreen,
        };
        assert_eq!(
            confirmed(world.engine.as_ref(), unconfirmed(live)).left,
            Left::Moved,
            "an asked tab still alive elsewhere moved; a close request isn't a close"
        );
        world
            .engine
            .tab_command(live, ardia_engine::TabCommand::CloseNow)
            .expect("the page closes");
        world.pump();
        assert_eq!(
            confirmed(world.engine.as_ref(), unconfirmed(live)).left,
            Left::Closed
        );
        let seen_closing = TabOut {
            left: Left::Closed,
            ..unconfirmed(live)
        };
        assert_eq!(confirmed(world.engine.as_ref(), seen_closing), seen_closing);
    }

    #[test]
    fn a_stale_timer_does_nothing() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        let first = book.arm(now + LONGEST_RETRY).expect("armed");
        let second = book.arm(now).expect("an earlier deadline re-arms");
        assert!(!book.fire(first));
        assert!(book.fire(second));
        book.timers_off = true;
        assert_eq!(book.arm(now), None);
    }
}
