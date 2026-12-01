use std::sync::{Arc, Weak};
use std::time::Duration;

use ardia_state::auto_clean_up;
use ardia_state::model::Millis;
use ardia_state::store::now_ms;
use ardia_state::{Action, BrowserState, BrowserStore, Interest, Subscription, Topics};
use parking_lot::{Condvar, Mutex};

pub const AUTO_TABS: &str = "clean_up_auto_tabs";
pub const AUTO_HIDDEN_PROFILE_TABS: &str = "clean_up_auto_hidden_profile_tabs";

#[derive(Default)]
struct Plan {
    due: Option<Millis>,
    generation: u64,
    stopped: bool,
}

struct Shared {
    store: Weak<BrowserStore>,
    plan: Mutex<Plan>,
    wake: Condvar,
    prev: Mutex<Arc<BrowserState>>,
    clock: Box<dyn Fn() -> Millis + Send + Sync>,
}

pub struct AutoCleanUp {
    shared: Arc<Shared>,
    _watch: Subscription,
}

impl Drop for AutoCleanUp {
    fn drop(&mut self) {
        self.shared.plan.lock().stopped = true;
        self.shared.wake.notify_all();
    }
}

impl Shared {
    fn schedule(&self, swept_at: Option<Millis>) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let now = (self.clock)();
        let state = store.snapshot();
        let at = auto_clean_up::next_auto_clean_up_at(&state, now, swept_at);
        let mut plan = self.plan.lock();
        plan.generation += 1;
        plan.due = at.map(|at| now + auto_clean_up::timer_delay(at, now, swept_at.is_some()));
        self.wake.notify_all();
    }

    fn changed(&self, state: &Arc<BrowserState>) {
        let prev = std::mem::replace(&mut *self.prev.lock(), Arc::clone(state));
        if auto_clean_up::inactive_for(state) != auto_clean_up::inactive_for(&prev) {
            self.schedule(None);
        }
    }

    fn sweep(&self) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let consent = crate::counted::current_period();
        let swept_at = (self.clock)();
        if let Some(after) = auto_clean_up::inactive_for(&store.snapshot()) {
            let windows: Vec<_> = store.snapshot().window_order.iter().cloned().collect();
            for window in &windows {
                self.clean_up_window(&store, window, after, None, swept_at, consent.as_ref());
            }
            let limits = auto_clean_up::hidden_sweep_limits(&store.snapshot(), after, swept_at);
            for (window, limit) in limits {
                self.clean_up_window(
                    &store,
                    &window,
                    after,
                    Some(limit),
                    swept_at,
                    consent.as_ref(),
                );
            }
        }
        self.schedule(Some(swept_at));
    }

    fn clean_up_window(
        &self,
        store: &BrowserStore,
        window: &ardia_state::WindowId,
        after: Millis,
        hidden_up_to: Option<usize>,
        now: Millis,
        consent: Option<&ardia_telemetry::Consent>,
    ) {
        let before = store.snapshot();
        let sweep = auto_clean_up::window_sweep(&before, window, after, hidden_up_to, now);
        if sweep.tabs.is_empty() {
            return;
        }
        let showing = before.windows.get(window).map(|w| w.profile_id.clone());
        if store
            .dispatch(Action::CleanUpTabs {
                tabs: sweep.tabs.clone(),
            })
            .is_err()
        {
            return;
        }
        let after_state = store.snapshot();
        let gone: Vec<_> = sweep
            .tabs
            .iter()
            .filter(|id| !after_state.tabs.contains_key(*id))
            .filter_map(|id| before.tabs.get(id))
            .collect();
        if gone.is_empty() {
            return;
        }
        let hidden = gone
            .iter()
            .filter(|t| Some(&t.profile_id) != showing.as_ref())
            .count();
        ardia_telemetry::counts::add_for(consent, AUTO_TABS, gone.len() as u64);
        ardia_telemetry::counts::add_for(consent, AUTO_HIDDEN_PROFILE_TABS, hidden as u64);
    }

    fn run(self: Arc<Self>) {
        loop {
            {
                let mut plan = self.plan.lock();
                loop {
                    if plan.stopped {
                        return;
                    }
                    match plan.due {
                        None => self.wake.wait(&mut plan),
                        Some(due) => {
                            let now = (self.clock)();
                            if due <= now {
                                plan.due = None;
                                break;
                            }
                            let generation = plan.generation;
                            let wait = Duration::from_millis((due - now).min(60_000) as u64);
                            self.wake.wait_for(&mut plan, wait);
                            if plan.generation != generation {
                                continue;
                            }
                        }
                    }
                }
            }
            self.sweep();
        }
    }
}

pub fn start(store: &Arc<BrowserStore>) -> Option<AutoCleanUp> {
    start_with(store, Box::new(now_ms))
}

pub fn start_with(
    store: &Arc<BrowserStore>,
    clock: Box<dyn Fn() -> Millis + Send + Sync>,
) -> Option<AutoCleanUp> {
    let shared = Arc::new(Shared {
        store: Arc::downgrade(store),
        plan: Mutex::new(Plan::default()),
        wake: Condvar::new(),
        prev: Mutex::new(store.snapshot()),
        clock,
    });
    let watched = Arc::downgrade(&shared);
    let watch = store.subscribe(Interest::Topics(Topics::SETTINGS), move |update| {
        if let Some(shared) = watched.upgrade() {
            shared.changed(&update.state);
        }
    });
    let runner = Arc::clone(&shared);
    let telemetry_scope = ardia_telemetry::scope::Carried::here();
    let spawned = std::thread::Builder::new()
        .name("ardia-auto-clean-up".into())
        .spawn(move || telemetry_scope.run(|| runner.run()));
    if let Err(problem) = spawned {
        log::warn!("automatic clean-up couldn't start: {problem}");
        return None;
    }
    shared.schedule(None);
    Some(AutoCleanUp {
        shared,
        _watch: watch,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use ardia_state::NewTab;
    use ardia_state::ids::IdGen;
    use ardia_state::settings::SettingsPatch;
    use ardia_state::windows::WindowKind;

    use super::*;

    const HOUR: Millis = 60 * 60 * 1000;

    struct World {
        store: Arc<BrowserStore>,
        clock: Arc<AtomicI64>,
        window: ardia_state::WindowId,
    }

    fn world(urls: &[&str]) -> World {
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::default(),
            IdGen::with_launch("t"),
        ));
        store
            .dispatch(Action::OpenWindow {
                kind: WindowKind::Main,
                profile: None,
                url: None,
                frame: None,
            })
            .expect("window");
        let window = store
            .read(|s| s.window_order.first().cloned())
            .expect("a window");
        for url in urls {
            store
                .dispatch(Action::NewTab {
                    window: window.clone(),
                    tab: NewTab {
                        url: Some((*url).to_owned()),
                        ..NewTab::default()
                    },
                })
                .expect("tab");
        }
        World {
            store,
            clock: Arc::new(AtomicI64::new(now_ms())),
            window,
        }
    }

    fn turn_on(world: &World, minutes: f64) {
        world
            .store
            .dispatch(Action::UpdateSettings {
                patch: SettingsPatch::new().set("cleanUpInactiveTabsAfterMinutes", minutes),
                from_sync: false,
            })
            .expect("settings");
    }

    fn open_tabs(world: &World) -> usize {
        world
            .store
            .read(|s| s.view_tabs(world.window.as_str(), None).len())
    }

    fn eventually(what: &str, check: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !check() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn counted_until(
        what: &str,
        done: impl Fn(&serde_json::Map<String, serde_json::Value>) -> bool,
    ) -> serde_json::Map<String, serde_json::Value> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = serde_json::Map::new();
        loop {
            let taken = ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref());
            for (field, value) in taken {
                let sum = seen.get(&field).and_then(|v| v.as_u64()).unwrap_or(0)
                    + value.as_u64().unwrap_or(0);
                seen.insert(field, serde_json::Value::from(sum));
            }
            if done(&seen) {
                return seen;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}: {seen:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn clocked(world: &World) -> Box<dyn Fn() -> Millis + Send + Sync> {
        let clock = Arc::clone(&world.clock);
        Box::new(move || clock.load(Ordering::SeqCst))
    }

    #[test]
    fn the_timer_closes_tabs_left_alone_past_the_setting_into_recently_cleaned() {
        let started = crate::telemetry::test_client::start_isolated(true);
        let world = world(&["https://a.test/", "https://b.test/", "https://c.test/"]);
        let before = open_tabs(&world);
        let _timer = start_with(&world.store, clocked(&world)).expect("starts");
        turn_on(&world, 60.0);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            open_tabs(&world),
            before,
            "nothing has been left alone for an hour yet"
        );
        world.clock.fetch_add(2 * HOUR, Ordering::SeqCst);
        turn_on(&world, 61.0);
        eventually("the old tabs to be cleaned up", || open_tabs(&world) == 1);
        let cleaned = world.store.read(|s| s.closed.cleaned_tabs.len());
        assert_eq!(
            cleaned,
            before - 1,
            "every tab but the active one went to Recently Cleaned"
        );
        assert!(started.client.is_sharing());
        let counts = counted_until("the clean-up to be counted", |c| {
            c.get(AUTO_TABS).and_then(|v| v.as_u64()).unwrap_or(0) >= (before - 1) as u64
        });
        assert_eq!(
            counts.get(AUTO_TABS).and_then(|v| v.as_u64()),
            Some((before - 1) as u64)
        );
        assert_eq!(
            counts
                .get(AUTO_HIDDEN_PROFILE_TABS)
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            0
        );
    }

    #[test]
    fn tabs_of_a_profile_the_window_is_not_showing_are_swept_and_counted_apart() {
        let _started = crate::telemetry::test_client::start_isolated(true);
        let world = world(&["https://a.test/", "https://b.test/"]);
        world
            .store
            .dispatch(Action::CreateProfileAs {
                id: ardia_state::ProfileId::new("work"),
                name: "Work".into(),
                color: None,
                icon: None,
            })
            .expect("profile");
        let home = world
            .store
            .read(|s| s.windows[&world.window].profile_id.clone());
        world
            .store
            .dispatch(Action::SwitchProfile {
                window: world.window.clone(),
                profile: ardia_state::ProfileId::new("work"),
            })
            .expect("switch");
        let hidden_before = world.store.read(|s| {
            s.windows[&world.window]
                .tab_ids
                .iter()
                .filter(|id| s.tabs.get(*id).is_some_and(|t| t.profile_id == home))
                .count()
        });
        assert!(
            hidden_before >= 2,
            "the home profile's tabs stay in the window, hidden"
        );
        let _timer = start_with(&world.store, clocked(&world)).expect("starts");
        world.clock.fetch_add(5 * HOUR, Ordering::SeqCst);
        turn_on(&world, 60.0);
        eventually("the hidden profile's stale tabs to be cleaned up", || {
            world.store.read(|s| {
                s.windows[&world.window]
                    .tab_ids
                    .iter()
                    .filter(|id| s.tabs.get(*id).is_some_and(|t| t.profile_id == home))
                    .count()
            }) < hidden_before
        });
        let counts = counted_until("the hidden profile's clean-up to be counted", |c| {
            c.get(AUTO_HIDDEN_PROFILE_TABS)
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                >= 1
        });
        let hidden = counts
            .get(AUTO_HIDDEN_PROFILE_TABS)
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let all = counts.get(AUTO_TABS).and_then(|v| v.as_u64()).unwrap_or(0);
        assert!(hidden >= 1, "{counts:?}");
        assert!(all >= hidden, "{counts:?}");
    }

    #[test]
    fn the_timer_is_off_until_a_clean_up_time_is_chosen() {
        let world = world(&["https://a.test/", "https://b.test/"]);
        let before = open_tabs(&world);
        let timer = start_with(&world.store, clocked(&world)).expect("starts");
        world.clock.fetch_add(400 * HOUR, Ordering::SeqCst);
        world
            .store
            .dispatch(Action::UpdateSettings {
                patch: SettingsPatch::new().set("autoHideTabs", true),
                from_sync: false,
            })
            .expect("settings");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(open_tabs(&world), before);
        assert_eq!(
            timer.shared.plan.lock().due,
            None,
            "no timer runs while it is off"
        );
    }
}
