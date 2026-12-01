use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use ardia_engine::{EngineProfileId, EngineTabId, TabAction};
use ardia_state::model::Millis;
use ardia_state::settings::Settings;
use ardia_state::{BrowserState, ProfileId, TabId};

use crate::coordinator::AppCoordinator;

pub const CHECK_EVERY_MS: Millis = 60_000;
pub const RELEASE_EVERY_MS: Millis = 60_000;
const SETTLE: Duration = Duration::from_secs(5);
const PERSONAL: &str = "";

pub fn profile_unload_delay(settings: &Settings) -> Option<Millis> {
    if !settings.memory_saver {
        return None;
    }
    settings
        .unload_profiles_after
        .minutes()
        .map(|minutes| Millis::from(minutes) * 60_000)
}

pub fn unloadable(engine_profile: &str) -> bool {
    engine_profile != PERSONAL && !engine_profile.contains('@')
}

pub fn shown_engine_profiles(state: &BrowserState) -> HashSet<String> {
    state
        .windows
        .values()
        .filter_map(|window| {
            let profile = if window.profile_id.is_incognito() {
                window.profile_id.incognito_original()
            } else {
                window.profile_id.clone()
            };
            state
                .profiles
                .contains_key(&profile)
                .then(|| state.engine_profile(&profile))
        })
        .collect()
}

pub fn cli_held_engine_profiles(state: &BrowserState) -> HashSet<String> {
    crate::control_tabs::holds_left()
        .into_iter()
        .filter_map(|held| state.tab(held.tab.as_str()))
        .map(|tab| state.engine_profile(&tab.profile_id))
        .collect()
}

pub fn profiles_in_use(state: &BrowserState) -> HashSet<String> {
    let mut in_use = shown_engine_profiles(state);
    in_use.extend(cli_held_engine_profiles(state));
    in_use
}

pub fn engine_profile_count(state: &BrowserState) -> usize {
    state
        .profiles
        .keys()
        .map(|profile| state.engine_profile(profile))
        .collect::<HashSet<_>>()
        .len()
}

#[derive(Debug, Default)]
pub struct IdleProfiles {
    idle_since: HashMap<String, Millis>,
    shown: HashSet<String>,
}

impl IdleProfiles {
    pub fn note_shown(&mut self, in_use: &HashSet<String>, now: Millis) {
        for profile in self.shown.difference(in_use) {
            self.idle_since.insert(profile.clone(), now);
        }
        for profile in in_use {
            self.idle_since.remove(profile);
        }
        self.shown = in_use.clone();
    }

    pub fn ready(
        &mut self,
        loaded: &HashSet<String>,
        in_use: &HashSet<String>,
        now: Millis,
        delay: Option<Millis>,
    ) -> Vec<String> {
        let Some(delay) = delay else {
            self.idle_since.clear();
            self.shown.clear();
            return Vec::new();
        };
        self.note_shown(in_use, now);
        self.idle_since
            .retain(|profile, _| loaded.contains(profile));
        let mut due: Vec<String> = Vec::new();
        for profile in loaded {
            if in_use.contains(profile) {
                continue;
            }
            let since = *self.idle_since.entry(profile.clone()).or_insert(now);
            if now - since >= delay {
                due.push(profile.clone());
            }
        }
        due.sort();
        due
    }

    pub fn due(&self, profile: &str, now: Millis, delay: Option<Millis>) -> bool {
        let Some(delay) = delay else {
            return false;
        };
        !self.shown.contains(profile)
            && self
                .idle_since
                .get(profile)
                .is_some_and(|since| now - since >= delay)
    }
}

#[derive(Debug, Default)]
pub struct ProfileUnloading {
    pub idle: IdleProfiles,
    pub unloaded: HashSet<String>,
    pub had_pages: HashSet<String>,
    pub last_check_at: Option<Millis>,
    pub last_release_at: Option<Millis>,
    pub eager_loaded: bool,
    pub reopened_at: HashMap<String, Instant>,
    pub kept_for_cli: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnloadOutcome {
    Unloaded,
    Busy(String),
    Settling,
}

impl AppCoordinator {
    fn engine_ids_of(
        &self,
        state: &BrowserState,
        folder: &str,
    ) -> Vec<(ProfileId, EngineProfileId)> {
        state
            .profiles
            .keys()
            .filter(|profile| state.engine_profile(profile) == folder)
            .filter_map(|profile| self.engine_profile(profile).map(|id| (profile.clone(), id)))
            .collect()
    }

    fn loaded_engine_profiles(&self, state: &BrowserState) -> HashSet<String> {
        state
            .profiles
            .keys()
            .filter(|profile| self.engine_profile(profile).is_some())
            .map(|profile| state.engine_profile(profile))
            .collect()
    }

    pub(crate) fn note_tab_had_page(&self, tab: &TabId) {
        let state = self.store().snapshot();
        let Some(profile) = state
            .tab(tab.as_str())
            .map(|listed| listed.profile_id.clone())
        else {
            return;
        };
        if profile.is_incognito() {
            return;
        }
        let folder = state.engine_profile(&profile);
        let mut bridge = self.bridge.lock();
        bridge.lifecycle.profiles.had_pages.insert(folder.clone());
        bridge.lifecycle.profiles.unloaded.remove(&folder);
    }

    pub(crate) fn load_profiles_eagerly(&self) {
        let state = self.store().snapshot();
        if state.settings.load_profiles_when_opened {
            return;
        }
        {
            let mut bridge = self.bridge.lock();
            if bridge.lifecycle.profiles.eager_loaded {
                return;
            }
            bridge.lifecycle.profiles.eager_loaded = true;
        }
        for profile in state.profiles.keys().filter(|p| !p.is_incognito()) {
            let _ = self.resolve_profile(profile);
        }
    }

    pub(crate) fn tend_profiles(&self, state: &BrowserState, now: Millis) {
        let (check, release) = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle.profiles;
            let check = book
                .last_check_at
                .is_none_or(|at| now - at >= CHECK_EVERY_MS);
            let release = book
                .last_release_at
                .is_none_or(|at| now - at >= RELEASE_EVERY_MS);
            if check {
                book.last_check_at = Some(now);
            }
            if release {
                book.last_release_at = Some(now);
            }
            (check, release)
        };
        let held = cli_held_engine_profiles(state);
        let mut in_use = shown_engine_profiles(state);
        in_use.extend(held.iter().cloned());
        {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle.profiles;
            book.idle.note_shown(&in_use, now);
            book.kept_for_cli.retain(|folder| held.contains(folder));
        }
        if check {
            self.check_idle_profiles(state, now);
        }
        if release {
            self.release_unused_profiles(state);
        }
    }

    fn check_idle_profiles(&self, state: &BrowserState, now: Millis) {
        let delay = profile_unload_delay(&state.settings);
        if delay.is_none() {
            let mut bridge = self.bridge.lock();
            bridge
                .lifecycle
                .profiles
                .idle
                .ready(&HashSet::new(), &HashSet::new(), now, None);
            return;
        }
        if engine_profile_count(state) < 2 {
            return;
        }
        let loaded: HashSet<String> = self
            .loaded_engine_profiles(state)
            .into_iter()
            .filter(|folder| unloadable(folder))
            .collect();
        let shown = shown_engine_profiles(state);
        let held = cli_held_engine_profiles(state);
        let mut in_use = shown.clone();
        in_use.extend(held.iter().cloned());
        let due = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle.profiles;
            book.kept_for_cli.retain(|folder| held.contains(folder));
            for folder in &held {
                if loaded.contains(folder)
                    && !shown.contains(folder)
                    && book.kept_for_cli.insert(folder.clone())
                {
                    ardia_telemetry::counts::count("profiles_kept_for_cli");
                }
            }
            book.idle.ready(&loaded, &in_use, now, delay)
        };
        for folder in due {
            self.unload_idle_profile(&folder, now, false);
        }
    }

    fn kept_from_unloading_by(
        &self,
        state: &BrowserState,
        tab: &TabId,
        shown: &HashSet<TabId>,
    ) -> Option<&'static str> {
        let Some(listed) = state.tab(tab.as_str()) else {
            return Some("tab");
        };
        if shown.contains(tab) {
            return Some("visible");
        }
        if listed.live.peek {
            return Some("ownWindow");
        }
        let bridge = self.bridge.lock();
        if bridge.pending_tabs.contains(tab) || bridge.closing_rows.contains(tab) {
            return Some("moving");
        }
        if bridge
            .media_access
            .get(tab)
            .is_some_and(|access| access.camera || access.microphone || access.screen)
        {
            return Some("capture");
        }
        if bridge.media.book.pip_open.contains(tab) {
            return Some("pictureInPicture");
        }
        if bridge.devtools_open.contains(tab) {
            return Some("devTools");
        }
        None
    }

    pub(crate) fn unload_idle_profile(
        &self,
        folder: &str,
        now: Millis,
        settled: bool,
    ) -> UnloadOutcome {
        let state = self.store().snapshot();
        let delay = profile_unload_delay(&state.settings);
        let in_use = profiles_in_use(&state).contains(folder);
        let due = self
            .bridge
            .lock()
            .lifecycle
            .profiles
            .idle
            .due(folder, now, delay);
        if !unloadable(folder) || in_use || !due {
            return UnloadOutcome::Busy("notDue".into());
        }
        let Some(engine) = self.engine().filter(|engine| engine.is_started()) else {
            return UnloadOutcome::Busy("profile".into());
        };
        let ids = self.engine_ids_of(&state, folder);
        let Some(&(_, engine_profile)) = ids.first() else {
            return UnloadOutcome::Unloaded;
        };
        let profiles: HashSet<ProfileId> = state
            .profiles
            .keys()
            .filter(|profile| state.engine_profile(profile) == folder)
            .cloned()
            .collect();
        if self
            .bridge
            .lock()
            .profile_waits
            .iter()
            .any(|waiting| profiles.contains(waiting))
        {
            return UnloadOutcome::Busy("loading".into());
        }
        let shown: HashSet<TabId> = crate::tab_lifecycle::shown_everywhere(&state);
        let hosted: Vec<(TabId, EngineTabId)> = self
            .bridge
            .lock()
            .tabs
            .iter()
            .filter(|(tab, _)| {
                state
                    .tab(tab.as_str())
                    .is_some_and(|listed| profiles.contains(&listed.profile_id))
            })
            .map(|(tab, engine_tab)| (tab.clone(), *engine_tab))
            .collect();
        for (tab, _) in &hosted {
            if let Some(held_by) = self.kept_from_unloading_by(&state, tab, &shown) {
                return UnloadOutcome::Busy(held_by.into());
            }
        }
        let engine_tabs: Vec<EngineTabId> = hosted.iter().map(|(_, tab)| *tab).collect();
        match engine.sleep_idle_profile(engine_profile, &engine_tabs) {
            Ok(Some(held_by)) if held_by == "sleeping" && !settled => {
                let folder = folder.to_owned();
                self.later_under(
                    "ardia-profile-unload",
                    crate::counted::token(),
                    SETTLE,
                    move |coordinator| {
                        if !coordinator.is_shutting_down() {
                            let _ = coordinator.unload_idle_profile(
                                &folder,
                                ardia_state::store::now_ms(),
                                true,
                            );
                        }
                    },
                );
                return UnloadOutcome::Settling;
            }
            Ok(Some(held_by)) => return UnloadOutcome::Busy(held_by),
            Ok(None) => {}
            Err(problem) => return UnloadOutcome::Busy(problem.to_string()),
        }
        let mut unloaded_tabs: Vec<TabId> = Vec::new();
        for (tab, engine_tab) in &hosted {
            self.bridge.lock().closing_tabs.insert(*engine_tab);
            let done = engine
                .tab_action(*engine_tab, TabAction::UnloadKeepingHistory)
                .unwrap_or(false);
            if !done {
                self.bridge.lock().closing_tabs.remove(engine_tab);
                self.apply_profile_unload(&unloaded_tabs);
                return UnloadOutcome::Busy("history".into());
            }
            self.unbind_tab(tab);
            self.bridge.lock().lifecycle.history_bound.remove(tab);
            unloaded_tabs.push(tab.clone());
        }
        let status = engine
            .unload_idle_profile(engine_profile)
            .unwrap_or_else(|_| "busy".into());
        self.apply_profile_unload(&unloaded_tabs);
        if status == "busy" {
            return UnloadOutcome::Busy("engine".into());
        }
        self.forget_engine_profile(engine_profile);
        for (profile, other_id) in &ids {
            if *other_id != engine_profile {
                self.forget_profile_binding(profile);
            }
        }
        self.bridge
            .lock()
            .lifecycle
            .profiles
            .unloaded
            .insert(folder.to_owned());
        ardia_telemetry::counts::count("profiles_unloaded");
        log::info!("an idle profile was unloaded to save memory");
        UnloadOutcome::Unloaded
    }

    pub(crate) fn note_profile_reopening(&self, folder: &str) {
        let reopened = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle.profiles;
            let reopened = book.unloaded.remove(folder);
            if reopened {
                book.reopened_at.insert(folder.to_owned(), Instant::now());
            }
            reopened
        };
        if reopened {
            ardia_telemetry::counts::count("unloaded_profiles_reopened");
        }
    }

    pub(crate) fn note_profile_reloaded(&self, profile: &ProfileId) {
        let folder = self.store().snapshot().engine_profile(profile);
        let reopened = self
            .bridge
            .lock()
            .lifecycle
            .profiles
            .reopened_at
            .remove(&folder);
        if let Some(at) = reopened {
            let ms = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
            ardia_telemetry::counts::add("unloaded_profile_reload_ms", ms);
        }
    }

    fn apply_profile_unload(&self, tabs: &[TabId]) {
        if !tabs.is_empty() {
            self.dispatch_quietly(ardia_state::actions::Action::ForgetPages {
                tabs: tabs.to_vec(),
            });
        }
        self.mark_dirty();
    }

    fn release_unused_profiles(&self, state: &BrowserState) {
        let Some(engine) = self.engine().filter(|engine| engine.is_started()) else {
            return;
        };
        let mut in_use: HashSet<String> = state
            .windows
            .values()
            .map(|window| state.engine_profile(&window.profile_id))
            .collect();
        {
            let bridge = self.bridge.lock();
            for (tab, _) in bridge.tabs.iter() {
                if let Some(listed) = state.tab(tab.as_str()) {
                    in_use.insert(state.engine_profile(&listed.profile_id));
                }
            }
            for waiting in &bridge.profile_waits {
                if state.profiles.contains_key(waiting) {
                    in_use.insert(state.engine_profile(waiting));
                }
            }
        }
        let releasing: Vec<String> = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle.profiles;
            let releasing: Vec<String> = book
                .had_pages
                .iter()
                .filter(|folder| unloadable(folder) && !in_use.contains(*folder))
                .cloned()
                .collect();
            for folder in &releasing {
                book.had_pages.remove(folder);
            }
            releasing
        };
        for folder in releasing {
            let mut unique: Vec<EngineProfileId> = Vec::new();
            for (_, engine_profile) in self.engine_ids_of(state, &folder) {
                if !unique.contains(&engine_profile) {
                    unique.push(engine_profile);
                }
            }
            for engine_profile in unique {
                match engine.release_profile(engine_profile) {
                    Ok(()) => {
                        self.forget_engine_profile(engine_profile);
                    }
                    Err(problem) if problem.is_gone() => {
                        self.forget_engine_profile(engine_profile);
                    }
                    Err(problem) => {
                        log::debug!("{engine_profile} stayed loaded: {problem}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ardia_state::settings::UnloadProfilesAfter;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn an_idle_profile_unloaded_and_opened_again_is_counted_with_its_reload_time() {
        use ardia_state::actions::Action;
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = crate::tab_lifecycle::tests::World::new(0);
        let app = &world.app;
        let work = app
            .dispatch_quietly(Action::CreateProfile {
                name: "Work".into(),
                color: None,
                icon: None,
            })
            .and_then(|outcome| outcome.profile)
            .expect("a profile");
        app.dispatch_quietly(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new()
                .set("memorySaver", true)
                .set("unloadProfilesAfter", "5m"),
            from_sync: false,
        });
        world.pump();
        let delay = 5 * 60_000;
        let folder = app.store().snapshot().engine_profile(&work);
        let unload_at = |at: Millis| {
            assert!(app.resolve_profile(&work).is_some(), "work is loaded");
            app.check_idle_profiles(&app.store().snapshot(), at);
            app.check_idle_profiles(&app.store().snapshot(), at + delay);
            assert!(app.engine_profile(&work).is_none(), "work was unloaded");
        };
        let taken = || ardia_telemetry::counts::take(consent.as_ref());
        let field = |counts: &serde_json::Map<String, serde_json::Value>, name: &str| {
            counts
                .get(name)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        taken();
        unload_at(1_000_000);
        assert_eq!(field(&taken(), "profiles_unloaded"), 1);
        assert!(app.resolve_profile(&work).is_some());
        world.pump();
        let counts = taken();
        assert_eq!(field(&counts, "unloaded_profiles_reopened"), 1);
        assert!(
            app.bridge.lock().lifecycle.profiles.reopened_at.is_empty(),
            "the reload closes the reopening"
        );
        assert!(
            app.resolve_profile(&work).is_some(),
            "a loaded profile isn't reopened"
        );
        assert_eq!(field(&taken(), "unloaded_profiles_reopened"), 0);

        unload_at(2_000_000);
        app.note_profile_reopening(&folder);
        std::thread::sleep(Duration::from_millis(20));
        let id = app.engine_profile(&work);
        assert!(id.is_none());
        assert!(app.resolve_profile(&work).is_some());
        world.pump();
        let counts = taken();
        assert_eq!(field(&counts, "profiles_unloaded"), 1);
        assert_eq!(field(&counts, "unloaded_profiles_reopened"), 1);
        assert!(field(&counts, "unloaded_profile_reload_ms") >= 20);
        drop(started);
    }

    #[test]
    fn a_profile_holding_cli_tabs_stays_loaded_and_is_counted_once() {
        use ardia_state::actions::Action;
        let _serial = crate::control_tabs::HOLD_TESTS.lock();
        let _scope = crate::control_scope::ControlScope::isolated();
        crate::control_tabs::release_all_holds();
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = crate::tab_lifecycle::tests::World::new(1);
        let app = &world.app;
        let work = app
            .dispatch_quietly(Action::CreateProfile {
                name: "Work".into(),
                color: None,
                icon: None,
            })
            .and_then(|outcome| outcome.profile)
            .expect("a profile");
        app.dispatch_quietly(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new()
                .set("memorySaver", true)
                .set("unloadProfilesAfter", "5m"),
            from_sync: false,
        });
        let tab = world.hidden[0].clone();
        app.dispatch_quietly(Action::MoveTabsToProfile {
            tabs: vec![tab.clone()],
            profile: work.clone(),
            before: None,
            background: true,
        });
        world.pump();
        let state = app.store().snapshot();
        assert_eq!(state.tab(tab.as_str()).map(|t| &t.profile_id), Some(&work));
        let folder = state.engine_profile(&work);
        assert!(!shown_engine_profiles(&state).contains(&folder));
        assert!(app.resolve_profile(&work).is_some(), "work is loaded");
        crate::control_tabs::hold_tabs_for_tests("agent", vec![tab.clone()]);
        assert!(cli_held_engine_profiles(&state).contains(&folder));
        let delay = 5 * 60_000;
        let kept = || {
            ardia_telemetry::counts::take(consent.as_ref())
                .get("profiles_kept_for_cli")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        let due = |at: Millis| {
            app.bridge
                .lock()
                .lifecycle
                .profiles
                .idle
                .due(&folder, at, Some(delay))
        };
        kept();
        app.check_idle_profiles(&state, 1_000_000);
        app.check_idle_profiles(&state, 1_000_000 + delay);
        assert!(!due(1_000_000 + delay), "a held profile isn't idle");
        assert!(app.engine_profile(&work).is_some(), "work stays loaded");
        assert_eq!(
            app.unload_idle_profile(&folder, 1_000_000 + delay, false),
            UnloadOutcome::Busy("notDue".into())
        );
        assert_eq!(kept(), 1);
        app.check_idle_profiles(&state, 1_000_000 + 2 * delay);
        assert_eq!(kept(), 0, "counted once per hold");
        crate::control_tabs::release_all_holds();
        app.tend_profiles(&state, 1_000_000 + 3 * delay);
        assert!(app.bridge.lock().lifecycle.profiles.kept_for_cli.is_empty());
        assert!(due(1_000_000 + 4 * delay), "idle once the hold ends");
        crate::control_tabs::hold_tabs_for_tests("agent", vec![tab]);
        app.check_idle_profiles(&state, 1_000_000 + 4 * delay);
        assert_eq!(kept(), 1, "a new hold counts again");
        crate::control_tabs::release_all_holds();
        drop(started);
    }

    #[test]
    fn the_unload_delay_needs_memory_saver() {
        let mut settings = Settings::default();
        assert_eq!(profile_unload_delay(&settings), None);
        settings.unload_profiles_after = UnloadProfilesAfter::FifteenMinutes;
        assert_eq!(profile_unload_delay(&settings), Some(15 * 60_000));
        settings.memory_saver = false;
        assert_eq!(profile_unload_delay(&settings), None);
    }

    #[test]
    fn personal_and_private_profiles_never_unload() {
        assert!(!unloadable(""));
        assert!(!unloadable("private-1@work"));
        assert!(unloadable("work"));
    }

    #[test]
    fn a_profile_unloads_once_it_has_been_idle_for_the_delay() {
        let mut idle = IdleProfiles::default();
        let delay = Some(5 * 60_000);
        let loaded = set(&["work", "play"]);
        assert!(idle.ready(&loaded, &set(&["work"]), 0, delay).is_empty());
        assert!(
            idle.ready(&loaded, &set(&["work"]), 4 * 60_000, delay)
                .is_empty()
        );
        assert_eq!(
            idle.ready(&loaded, &set(&["work"]), 5 * 60_000, delay),
            vec!["play".to_owned()]
        );
        assert!(idle.due("play", 5 * 60_000, delay));
        assert!(!idle.due("work", 5 * 60_000, delay));
        idle.note_shown(&set(&["play"]), 6 * 60_000);
        assert!(!idle.due("play", 20 * 60_000, delay));
        assert!(
            idle.ready(&loaded, &set(&["play"]), 10 * 60_000, delay)
                .is_empty()
        );
        assert_eq!(
            idle.ready(&loaded, &set(&["play"]), 11 * 60_000, delay),
            vec!["work".to_owned()]
        );
        assert!(idle.ready(&loaded, &set(&[]), 11 * 60_000, None).is_empty());
        assert!(!idle.due("work", 11 * 60_000, delay));
    }

    #[test]
    fn releasing_unused_shared_data_profile_keeps_both_spaces_working_for_pins_and_search() {
        use ardia_state::actions::{Action, NewTab};
        use ardia_state::model::TabPin;
        let world = crate::tab_lifecycle::tests::World::new(0);
        let app = &world.app;
        let window = app.store().snapshot().window_order[0].clone();
        let personal = ProfileId::default_profile();
        let work = app
            .dispatch_action(Action::CreateProfile {
                name: "Work".into(),
                color: None,
                icon: None,
            })
            .unwrap()
            .profile
            .expect("work profile");
        let side = app
            .dispatch_action(Action::CreateProfile {
                name: "Side".into(),
                color: None,
                icon: None,
            })
            .unwrap()
            .profile
            .expect("side profile");
        app.dispatch_action(Action::ShareProfileData {
            profile: side.clone(),
            with: work.clone(),
        })
        .unwrap();
        world.pump();

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: work.clone(),
        })
        .unwrap();
        let work_tab = app
            .dispatch_action(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some("https://work.example/".into()),
                    profile: Some(work.clone()),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(app.engine_tab(&work_tab).is_some());

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: side.clone(),
        })
        .unwrap();
        let pinned = app
            .dispatch_action(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some("https://pinned.example/".into()),
                    profile: Some(side.clone()),
                    pin: Some(TabPin::Row),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(app.engine_tab(&pinned).is_some());

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: personal,
        })
        .unwrap();
        let shared_tabs: Vec<TabId> = app
            .store()
            .snapshot()
            .tabs
            .values()
            .filter(|t| t.profile_id == work || t.profile_id == side)
            .map(|t| t.id.clone())
            .collect();
        app.dispatch_action(Action::CloseTabs {
            tabs: shared_tabs,
            last_closes_window: false,
        })
        .unwrap();
        world.pump();
        assert!(
            app.store().snapshot().tab(pinned.as_str()).is_some(),
            "closing a pinned tab unloads it while keeping the pin in the sidebar"
        );
        assert!(
            app.engine_tab(&pinned).is_none(),
            "pinned tab must be unloaded before releasing the unused shared profile"
        );

        app.tend_profiles(
            &app.store().snapshot(),
            ardia_state::store::now_ms() + RELEASE_EVERY_MS + 1,
        );
        world.pump();
        assert!(
            app.engine_profile(&work).is_none() && app.engine_profile(&side).is_none(),
            "releasing an unused shared folder must forget every space mapped to it"
        );

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: side.clone(),
        })
        .unwrap();
        world.pump();
        app.dispatch_action(Action::ActivateTab {
            tab: pinned.clone(),
        })
        .unwrap();
        world.pump();
        assert!(
            app.engine_tab(&pinned).is_some(),
            "pinned tab in shared space must open after unused profile release"
        );
        assert!(
            app.service_profile_dir(&side).is_some(),
            "shared space must have a service profile dir for search suggestions"
        );
        let search = app
            .dispatch_action(Action::NewTab {
                window,
                tab: NewTab {
                    url: Some("https://www.google.com/search?q=ardia".into()),
                    profile: Some(side),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(
            app.engine_tab(&search).is_some(),
            "search in shared space must open after unused profile release"
        );
    }

    #[test]
    fn unloading_a_shared_profile_reopens_cleanly_and_waits_for_a_loading_sibling() {
        use ardia_state::actions::{Action, NewTab};
        use ardia_state::model::TabPin;
        let world = crate::tab_lifecycle::tests::World::new(0);
        let app = &world.app;
        let window = app.store().snapshot().window_order[0].clone();
        let work = app
            .dispatch_action(Action::CreateProfile {
                name: "Work".into(),
                color: None,
                icon: None,
            })
            .unwrap()
            .profile
            .expect("work profile");
        let side = app
            .dispatch_action(Action::CreateProfile {
                name: "Side".into(),
                color: None,
                icon: None,
            })
            .unwrap()
            .profile
            .expect("side profile");
        app.dispatch_action(Action::ShareProfileData {
            profile: side.clone(),
            with: work.clone(),
        })
        .unwrap();
        app.dispatch_action(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new()
                .set("memorySaver", true)
                .set("unloadProfilesAfter", "5m"),
            from_sync: false,
        })
        .unwrap();
        world.pump();

        let delay = 5 * 60_000;
        let folder = app.store().snapshot().engine_profile(&work);
        assert!(app.resolve_profile(&work).is_some());
        world.pump();
        app.bridge.lock().profile_waits.insert(side.clone());
        app.check_idle_profiles(&app.store().snapshot(), 1_000_000);
        assert_eq!(
            app.unload_idle_profile(&folder, 1_000_000 + delay, false),
            UnloadOutcome::Busy("loading".into()),
            "a shared folder must not unload while a sibling space is loading it"
        );
        app.bridge.lock().profile_waits.remove(&side);

        assert!(app.resolve_profile(&side).is_some());
        world.pump();
        app.check_idle_profiles(&app.store().snapshot(), 2_000_000);
        app.check_idle_profiles(&app.store().snapshot(), 2_000_000 + delay);
        assert!(app.engine_profile(&work).is_none());
        assert!(app.engine_profile(&side).is_none());

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: side.clone(),
        })
        .unwrap();
        let pinned = app
            .dispatch_action(Action::NewTab {
                window,
                tab: NewTab {
                    url: Some("https://pinned.example/".into()),
                    profile: Some(side),
                    pin: Some(TabPin::Row),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(app.engine_tab(&pinned).is_some());
    }

    #[test]
    fn a_space_recovering_from_failed_profile_loads_opens_pinned_tabs_and_search() {
        use ardia_state::actions::{Action, NewTab};
        use ardia_state::model::TabPin;
        let world = crate::tab_lifecycle::tests::World::new(0);
        let app = &world.app;
        let window = app.store().snapshot().window_order[0].clone();
        let side = app
            .dispatch_action(Action::CreateProfile {
                name: "Side".into(),
                color: None,
                icon: None,
            })
            .unwrap()
            .profile
            .expect("side profile");
        app.dispatch_action(Action::ShareProfileData {
            profile: side.clone(),
            with: ProfileId::default_profile(),
        })
        .unwrap();
        world.pump();

        for _ in 0..4 {
            app.profile_ready(
                &side,
                Err(ardia_engine::EngineError::failed("transient failure")),
            );
        }

        app.dispatch_action(Action::SwitchProfile {
            window: window.clone(),
            profile: side.clone(),
        })
        .unwrap();
        let pinned = app
            .dispatch_action(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some("https://pinned.example/".into()),
                    profile: Some(side.clone()),
                    pin: Some(TabPin::Row),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(
            app.engine_tab(&pinned).is_some(),
            "pinned tab must open after earlier transient profile load failures"
        );
        let search = app
            .dispatch_action(Action::NewTab {
                window,
                tab: NewTab {
                    url: Some("https://www.google.com/search?q=ardia".into()),
                    profile: Some(side),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        world.pump();
        assert!(
            app.engine_tab(&search).is_some(),
            "search must open after earlier transient profile load failures"
        );
    }
}
