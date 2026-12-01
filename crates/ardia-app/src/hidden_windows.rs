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

#[derive(Clone, Debug)]
pub struct Hidden {
    pub profile: EngineProfileId,
    pub purpose: Purpose,
    pub state: State,
    pub tabs: HashSet<EngineTabId>,
    next_ask: Option<Instant>,
    wait: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabOut {
    pub closed_on_request: bool,
    pub owned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone {
    pub profile: EngineProfileId,
    pub purpose: Purpose,
    pub last_of_profile: bool,
}

#[derive(Default)]
pub struct HiddenWindows {
    windows: HashMap<EngineWindowId, Hidden>,
    asked_tabs: HashSet<EngineTabId>,
    armed: Option<Instant>,
}

impl HiddenWindows {
    pub fn get(&self, window: EngineWindowId) -> Option<&Hidden> {
        self.windows.get(&window)
    }

    pub fn owns(&self, window: EngineWindowId) -> bool {
        self.windows.contains_key(&window)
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

    pub fn unreserve(&mut self, window: EngineWindowId) {
        if let Some(hidden) = self.windows.get_mut(&window)
            && let State::Reserved(held) = hidden.state
        {
            hidden.state = if held > 1 {
                State::Reserved(held - 1)
            } else {
                State::Idle
            };
        }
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

    pub fn tab_out(&mut self, tab: EngineTabId, now: Instant) -> (TabOut, Vec<Ask>) {
        let closed_on_request = self.asked_tabs.remove(&tab);
        let mut out = TabOut {
            closed_on_request,
            owned: false,
        };
        let mut asks = Vec::new();
        for (window, hidden) in self.windows.iter_mut() {
            if hidden.tabs.remove(&tab) {
                out.owned = true;
                if hidden.state == State::Closing && hidden.tabs.is_empty() {
                    hidden.next_ask = Some(now + hidden.wait);
                    asks.push(Ask::CloseWindow(*window));
                }
            }
        }
        (out, asks)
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
        vec![Self::ask_for(window, hidden, &mut self.asked_tabs)]
    }

    fn ask_for(window: EngineWindowId, hidden: &Hidden, asked: &mut HashSet<EngineTabId>) -> Ask {
        if hidden.tabs.is_empty() {
            return Ask::CloseWindow(window);
        }
        let mut tabs: Vec<EngineTabId> = hidden.tabs.iter().copied().collect();
        tabs.sort_by_key(|tab| tab.get());
        asked.extend(tabs.iter().copied());
        Ask::CloseTabs(tabs)
    }

    pub fn closed(&mut self, window: EngineWindowId) -> Option<Gone> {
        let hidden = self.windows.remove(&window)?;
        for tab in &hidden.tabs {
            self.asked_tabs.remove(tab);
        }
        let last_of_profile = !self
            .windows
            .values()
            .any(|other| other.profile == hidden.profile);
        Some(Gone {
            profile: hidden.profile,
            purpose: hidden.purpose,
            last_of_profile,
        })
    }

    pub fn due(&mut self, now: Instant) -> Vec<Ask> {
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
            asks.push(Self::ask_for(window, &hidden, &mut self.asked_tabs));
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

    pub fn listed(&mut self, window: EngineWindowId, tabs: &[EngineTabId]) {
        if let Some(hidden) = self.windows.get_mut(&window) {
            hidden.tabs = tabs.iter().copied().collect();
        }
    }

    pub fn next_due(&self) -> Option<Instant> {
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

    fn arm(&mut self, at: Instant) -> bool {
        if self.armed.is_some_and(|armed| armed <= at) {
            return false;
        }
        self.armed = Some(at);
        true
    }
}

pub struct HiddenReservation {
    coordinator: Weak<AppCoordinator>,
    pub window: EngineWindowId,
}

impl Drop for HiddenReservation {
    fn drop(&mut self) {
        if let Some(c) = self.coordinator.upgrade() {
            c.hidden(|book| book.unreserve(self.window));
            c.close_hidden_if_idle_and_empty(self.window);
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

impl AppCoordinator {
    pub(crate) fn hidden<R>(&self, run: impl FnOnce(&mut HiddenWindows) -> R) -> R {
        run(&mut self.bridge.lock().hidden)
    }

    pub(crate) fn hidden_window(
        &self,
        profile: EngineProfileId,
        purpose: Purpose,
        make: impl FnOnce() -> Option<EngineWindowId>,
    ) -> Option<EngineWindowId> {
        if let Some(window) = self.hidden(|book| book.usable(profile, purpose)) {
            return Some(window);
        }
        let window = make()?;
        self.hidden(|book| book.add(window, profile, purpose));
        Some(window)
    }

    pub(crate) fn reserve_hidden(
        &self,
        profile: EngineProfileId,
        purpose: Purpose,
        make: impl FnOnce() -> Option<EngineWindowId>,
    ) -> Option<HiddenReservation> {
        let window = self.hidden_window(profile, purpose, make)?;
        if !self.hidden(|book| book.reserve(window)) {
            return None;
        }
        Some(HiddenReservation {
            coordinator: self.weak(),
            window,
        })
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
        let now = Instant::now();
        if let Some(engine) = self.engine() {
            let owned: Vec<(EngineWindowId, EngineProfileId)> = self.hidden(|book| {
                book.windows_of(None, None)
                    .into_iter()
                    .filter_map(|window| book.get(window).map(|hidden| (window, hidden.profile)))
                    .collect()
            });
            for (window, profile) in owned {
                if let Ok(tabs) = engine.tabs_for_profile(window, profile) {
                    self.hidden(|book| book.listed(window, &tabs));
                }
            }
        }
        self.hidden(|book| book.hurry(now));
        self.tick_hidden_windows_at(now);
    }

    pub fn tick_hidden_windows_at(&self, now: Instant) {
        let asks = self.hidden(|book| {
            book.armed = None;
            book.due(now)
        });
        add("cli_offscreen_close_reasks", asks.len() as u64);
        self.ask_engine(asks);
    }

    pub(crate) fn hidden_tab_inserted(&self, window: EngineWindowId, tab: EngineTabId) {
        let closing = self.hidden(|book| {
            book.tab_in(window, tab)
                && book
                    .get(window)
                    .is_some_and(|hidden| hidden.state == State::Closing)
        });
        if closing {
            self.close_hidden(window);
        }
    }

    pub(crate) fn hidden_tab_removed(&self, tab: EngineTabId) {
        let (out, asks) = self.hidden(|book| book.tab_out(tab, Instant::now()));
        if out.closed_on_request {
            add("cli_offscreen_tabs_closed", 1);
        }
        self.ask_engine(asks);
    }

    pub(crate) fn hidden_window_closed(&self, window: EngineWindowId) {
        let Some(gone) = self.hidden(|book| book.closed(window)) else {
            return;
        };
        if gone.purpose == Purpose::Offscreen {
            add("cli_offscreen_windows_released", 1);
        }
        if gone.last_of_profile {
            self.post(|coordinator| {
                coordinator.release_unused_profiles(&coordinator.store().snapshot());
            });
        }
    }

    fn ask_engine(&self, asks: Vec<Ask>) {
        if asks.is_empty() {
            self.arm_hidden_timer();
            return;
        }
        if let Some(engine) = self.engine() {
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
        if !self.hidden(|book| book.arm(at)) {
            return;
        }
        let weak = self.weak();
        let wait = at.saturating_duration_since(Instant::now());
        self.spawn(async move {
            let _ = crate::control_ops::targets::timer(wait).await;
            if let Some(coordinator) = weak.upgrade() {
                coordinator.tick_hidden_windows_at(Instant::now());
            }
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

    #[test]
    fn a_reserved_window_is_never_closed_and_is_reused_by_the_next_request() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        assert!(book.reserve(window(1)));
        assert!(book.close(window(1), now).is_empty());
        assert_eq!(book.usable(profile(1), Purpose::Offscreen), Some(window(1)));
        assert!(book.reserve(window(1)));
        book.unreserve(window(1));
        assert_eq!(
            book.get(window(1)).map(|h| h.state),
            Some(State::Reserved(1))
        );
        book.unreserve(window(1));
        assert_eq!(book.get(window(1)).map(|h| h.state), Some(State::Idle));
    }

    #[test]
    fn a_closing_window_asks_its_tabs_then_itself_and_is_gone_only_on_its_event() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        assert_eq!(
            book.close(window(1), now),
            vec![Ask::CloseTabs(vec![tab(7)])]
        );
        assert_eq!(
            book.usable(profile(1), Purpose::Offscreen),
            None,
            "a closing window isn't handed out"
        );
        let (out, asks) = book.tab_out(tab(7), now);
        assert!(out.closed_on_request && out.owned);
        assert_eq!(asks, vec![Ask::CloseWindow(window(1))]);
        assert!(book.profile_busy(profile(1)), "asking isn't closing");
        let gone = book.closed(window(1)).expect("owned");
        assert!(gone.last_of_profile);
        assert!(!book.profile_busy(profile(1)));
    }

    #[test]
    fn a_close_that_never_happens_is_asked_again_forever_on_a_growing_wait() {
        let mut book = HiddenWindows::default();
        let start = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        book.close(window(1), start);
        assert!(book.due(start).is_empty(), "not before the first wait");
        let mut at = start;
        let mut waits = Vec::new();
        for _ in 0..40 {
            let next = book.next_due().expect("still closing");
            waits.push(next - at);
            at = next;
            assert_eq!(book.due(at), vec![Ask::CloseTabs(vec![tab(7)])]);
        }
        assert_eq!(waits[0], FIRST_RETRY);
        assert_eq!(waits[1], FIRST_RETRY * 2);
        assert_eq!(*waits.last().expect("waits"), LONGEST_RETRY);
        assert!(book.next_due().is_some(), "there is no last try");
    }

    #[test]
    fn a_reconnect_asks_every_closing_window_again_at_once_and_keeps_what_was_asked() {
        let mut book = HiddenWindows::default();
        let start = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        book.close(window(1), start);
        let later = start + Duration::from_millis(10);
        assert!(book.due(later).is_empty());
        book.hurry(later);
        assert_eq!(book.due(later), vec![Ask::CloseTabs(vec![tab(7)])]);
        let (out, _) = book.tab_out(tab(7), later);
        assert!(
            out.closed_on_request,
            "a close asked before the reconnect still counts when it lands"
        );
    }

    #[test]
    fn a_listing_never_ends_a_window() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.tab_in(window(1), tab(7));
        book.close(window(1), now);
        book.listed(window(1), &[]);
        assert!(book.owns(window(1)));
        assert_eq!(
            book.due(now + LONGEST_RETRY),
            vec![Ask::CloseWindow(window(1))]
        );
        assert!(book.owns(window(1)), "only WindowClosed ends it");
    }

    #[test]
    fn a_tab_that_turns_up_in_a_closing_window_is_closed_too() {
        let mut book = HiddenWindows::default();
        let now = Instant::now();
        book.add(window(1), profile(1), Purpose::Offscreen);
        book.close(window(1), now);
        assert!(book.tab_in(window(1), tab(8)));
        assert_eq!(
            book.close(window(1), now),
            vec![Ask::CloseTabs(vec![tab(8)])]
        );
    }
}
