use std::collections::{HashMap, HashSet};
use std::sync::Weak;
use std::time::{Duration, Instant};

use ardia_engine::{BrowserEngine, EngineTabId};
use ardia_state::actions::{Action, PageUpdate};
use ardia_state::model::{Millis, PageKind};
use ardia_state::settings::{BatterySaverWhen, MemorySaverMode, NewTabOpens, Settings};
use ardia_state::tabs::Tab;
use ardia_state::windows::{BrowserWindow, Toast, ToastKind, WindowKind};
use ardia_state::{BrowserState, TabId, WindowId};
use ardia_telemetry::Consent;
use serde_json::{Value, json};

use crate::coordinator::AppCoordinator;
use crate::system_state::{MemoryPressure, SystemState};

pub const LAUNCH_SETTLES_AFTER: Duration = Duration::from_millis(1500);
pub const NEW_TAB_PREWARM_DELAY: Duration = Duration::from_millis(120);
pub const RECENT_TABS_AFTER: Duration = Duration::from_secs(3);
pub const RECENT_TABS_STEP: Duration = Duration::from_secs(2);
pub const LIFECYCLE_TICK: Duration = Duration::from_secs(5);
const RECENT_TABS_WITHIN_MS: Millis = 24 * 60 * MINUTE_MS;
const MINUTE_MS: Millis = 60_000;
const RECENTLY_SEEN_MS: Millis = 10 * MINUTE_MS;
const RECENTLY_AUDIBLE_MS: Millis = MINUTE_MS;
const FREQUENT_SWITCHES: u32 = 15;
const SLEEPS_PER_TICK: usize = 4;
const SWEEP_EVERY_MS: Millis = MINUTE_MS;
const PRESSURE_ARMS_AFTER: Duration = Duration::from_secs(10);
const ASK_AGAIN_MS: Millis = 10 * MINUTE_MS;
const KEPT_RECENTLY_MS: Millis = 60 * MINUTE_MS;
const LOW_BATTERY_PERCENT: f64 = 20.0;
const GIB: f64 = (1u64 << 30) as f64;
const OVERRIDDEN_BY_ASKING: [i32; 10] = [6, 7, 13, 14, 23, 25, 100, 101, 102, 103];
const REOPENED_SOON_MS: Millis = 30 * MINUTE_MS;
pub const MENU_SLEEP_SETTLES_MS: Millis = 10_000;
pub const UNUSED_SWEEP_MS: Millis = 5 * MINUTE_MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewTabPrewarm {
    Open,
    Wait(Duration),
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SleepRules {
    pub tabs: usize,
    pub hidden_ms: Millis,
    pub pressure: MemoryPressure,
    pub per_tick: usize,
    pub every_ms: Millis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SleepVeto {
    NotSleepable,
    Shown,
    CliSession,
    Call,
    PictureInPicture,
    Audible,
    RecentlyAudible,
    FrequentlyUsed,
    ReopenedSoon,
    RecentlySeen,
    KeptRecently,
    Loading,
    TypedInput,
    PostedDocument,
    BeforeUnload,
    Download,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabSleepFacts {
    pub id: TabId,
    pub sleepable: bool,
    pub shown: bool,
    pub cli_session: bool,
    pub last_seen_at: Millis,
    pub switches: u32,
    pub audible: bool,
    pub last_audible_at: Millis,
    pub call: bool,
    pub picture_in_picture: bool,
    pub loading: bool,
    pub ask_again_at: Millis,
    pub reopened_soon: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SleepPlan {
    pub sleep: Vec<TabId>,
    pub vetoed: Vec<(TabId, SleepVeto)>,
}

pub fn sleep_rules(settings: &Settings, system: Option<&SystemState>) -> Option<SleepRules> {
    let system = system.filter(|_| settings.memory_saver)?;
    let (floor, ceiling, per_gib, hidden_ms) = match settings.memory_saver_mode {
        MemorySaverMode::Moderate => (20, 48, 2.0, 120 * MINUTE_MS),
        MemorySaverMode::Balanced => (10, 24, 1.0, 60 * MINUTE_MS),
        MemorySaverMode::Maximum => (5, 12, 0.5, 30 * MINUTE_MS),
    };
    let pressured = |pressure_hidden_ms: Millis, every_ms: Millis| SleepRules {
        tabs: floor,
        hidden_ms: hidden_ms.min(pressure_hidden_ms),
        pressure: system.memory_pressure,
        per_tick: SLEEPS_PER_TICK,
        every_ms,
    };
    Some(match system.memory_pressure {
        MemoryPressure::Warning => pressured(5 * MINUTE_MS, 15_000),
        MemoryPressure::Critical => pressured(2 * MINUTE_MS, 10_000),
        MemoryPressure::Normal => SleepRules {
            tabs: floor
                .max((system.physical_memory as f64 / GIB * per_gib).round() as usize)
                .min(ceiling),
            hidden_ms,
            pressure: MemoryPressure::Normal,
            per_tick: SLEEPS_PER_TICK,
            every_ms: SWEEP_EVERY_MS,
        },
    })
}

fn seen_window_ms(rules: &SleepRules) -> Millis {
    if rules.pressure == MemoryPressure::Normal {
        rules.hidden_ms.max(RECENTLY_SEEN_MS)
    } else {
        rules.hidden_ms
    }
}

pub fn sleep_veto(tab: &TabSleepFacts, now: Millis, rules: &SleepRules) -> Option<SleepVeto> {
    if !tab.sleepable {
        return Some(SleepVeto::NotSleepable);
    }
    if tab.shown {
        return Some(SleepVeto::Shown);
    }
    if tab.cli_session {
        return Some(SleepVeto::CliSession);
    }
    if tab.call {
        return Some(SleepVeto::Call);
    }
    if tab.picture_in_picture {
        return Some(SleepVeto::PictureInPicture);
    }
    if tab.audible {
        return Some(SleepVeto::Audible);
    }
    if now - tab.last_audible_at < RECENTLY_AUDIBLE_MS {
        return Some(SleepVeto::RecentlyAudible);
    }
    if tab.switches >= FREQUENT_SWITCHES {
        return Some(SleepVeto::FrequentlyUsed);
    }
    if tab.reopened_soon && rules.pressure == MemoryPressure::Normal {
        return Some(SleepVeto::ReopenedSoon);
    }
    if now - tab.last_seen_at < seen_window_ms(rules) {
        return Some(SleepVeto::RecentlySeen);
    }
    if tab.ask_again_at > now {
        return Some(SleepVeto::KeptRecently);
    }
    if tab.loading {
        return Some(SleepVeto::Loading);
    }
    None
}

pub fn tabs_to_sleep(awake: &[TabSleepFacts], now: Millis, rules: &SleepRules) -> SleepPlan {
    let mut plan = SleepPlan::default();
    if awake.len() <= rules.tabs {
        return plan;
    }
    let recency = |t: &TabSleepFacts| if t.shown { now } else { t.last_seen_at };
    let mut ordered: Vec<&TabSleepFacts> = awake.iter().collect();
    ordered.sort_by_key(|t| std::cmp::Reverse(recency(t)));
    for tab in ordered.into_iter().skip(rules.tabs).rev() {
        match sleep_veto(tab, now, rules) {
            Some(veto) => plan.vetoed.push((tab.id.clone(), veto)),
            None => plan.sleep.push(tab.id.clone()),
        }
    }
    plan
}

pub fn unused_after_ms(settings: &Settings) -> Option<Millis> {
    let hours = settings
        .sleep_unused_tabs_after
        .hours()
        .filter(|_| settings.memory_saver)?;
    Some(hours as Millis * 60 * MINUTE_MS)
}

pub fn unused_tabs_to_sleep(awake: &[TabSleepFacts], now: Millis, after_ms: Millis) -> SleepPlan {
    let rules = SleepRules {
        tabs: 0,
        hidden_ms: after_ms,
        pressure: MemoryPressure::Normal,
        per_tick: SLEEPS_PER_TICK,
        every_ms: UNUSED_SWEEP_MS,
    };
    let mut ordered: Vec<&TabSleepFacts> = awake.iter().collect();
    ordered.sort_by_key(|t| t.last_seen_at);
    let mut plan = SleepPlan::default();
    for tab in ordered {
        let plain = TabSleepFacts {
            switches: 0,
            reopened_soon: false,
            ..tab.clone()
        };
        match sleep_veto(&plain, now, &rules) {
            Some(SleepVeto::RecentlySeen) => {}
            Some(veto) => plan.vetoed.push((tab.id.clone(), veto)),
            None => plan.sleep.push(tab.id.clone()),
        }
    }
    plan
}

pub fn slept_past_soft_keeps(kept_by: &[i32]) -> bool {
    kept_by == [ardia_engine::KEPT_SLEPT_PAST_SOFT_KEEPS]
}

pub fn veto_field(veto: SleepVeto) -> Option<&'static str> {
    Some(match veto {
        SleepVeto::CliSession => "sleep_kept_cli_session",
        SleepVeto::Call => "sleep_kept_call",
        SleepVeto::PictureInPicture => "sleep_kept_picture_in_picture",
        SleepVeto::Audible => "sleep_kept_audible",
        SleepVeto::RecentlyAudible => "sleep_kept_recently_audible",
        SleepVeto::FrequentlyUsed => "sleep_kept_frequently_used",
        SleepVeto::ReopenedSoon => "sleep_kept_reopened_soon",
        SleepVeto::TypedInput => "sleep_kept_typed_input",
        SleepVeto::PostedDocument => "sleep_kept_posted_document",
        SleepVeto::BeforeUnload => "sleep_kept_before_unload",
        SleepVeto::Download => "sleep_kept_download",
        SleepVeto::Other => "sleep_kept_other",
        SleepVeto::NotSleepable
        | SleepVeto::Shown
        | SleepVeto::RecentlySeen
        | SleepVeto::KeptRecently
        | SleepVeto::Loading => return None,
    })
}

fn engine_code_veto(code: i32) -> SleepVeto {
    match code {
        -1 => SleepVeto::NotSleepable,
        4 | 22 => SleepVeto::Shown,
        5 => SleepVeto::Audible,
        6 => SleepVeto::RecentlyAudible,
        7 => SleepVeto::RecentlySeen,
        8 => SleepVeto::PictureInPicture,
        15..=19 => SleepVeto::Call,
        26 | 27 => SleepVeto::TypedInput,
        100 => SleepVeto::PostedDocument,
        101 => SleepVeto::BeforeUnload,
        102 => SleepVeto::Download,
        103 => SleepVeto::CliSession,
        _ => SleepVeto::Other,
    }
}

pub fn engine_veto(kept_by: &[i32]) -> Option<SleepVeto> {
    const ORDER: [SleepVeto; 12] = [
        SleepVeto::PostedDocument,
        SleepVeto::BeforeUnload,
        SleepVeto::TypedInput,
        SleepVeto::Download,
        SleepVeto::CliSession,
        SleepVeto::Call,
        SleepVeto::PictureInPicture,
        SleepVeto::Audible,
        SleepVeto::RecentlyAudible,
        SleepVeto::RecentlySeen,
        SleepVeto::Shown,
        SleepVeto::NotSleepable,
    ];
    if kept_by.is_empty() {
        return None;
    }
    let vetoes: HashSet<SleepVeto> = kept_by.iter().copied().map(engine_code_veto).collect();
    Some(
        ORDER
            .into_iter()
            .find(|veto| vetoes.contains(veto))
            .unwrap_or(SleepVeto::Other),
    )
}

pub fn kept_awake_reason(kept_by: &[i32]) -> &'static str {
    let Some(code) = kept_by
        .iter()
        .find(|code| !OVERRIDDEN_BY_ASKING.contains(code))
    else {
        return "other";
    };
    match code {
        -1 => "noPage",
        5 => "audio",
        8 => "pictureInPicture",
        15..=19 => "capturing",
        20 | 21 => "device",
        24 => "devTools",
        26 | 27 => "typedInput",
        100 => "postedDocument",
        101 => "beforeUnload",
        102 => "download",
        _ => "other",
    }
}

static MENU_SLEEP_KEPT_REASON: parking_lot::Mutex<Option<(Option<Consent>, &'static str)>> =
    parking_lot::Mutex::new(None);
static MENU_SLEEP_KEPT_REASON_SENT: std::sync::Once = std::sync::Once::new();

pub fn note_menu_sleep_kept_reason(consent: Option<&Consent>, reason: &'static str) {
    if !ardia_telemetry::still_valid(consent) {
        return;
    }
    MENU_SLEEP_KEPT_REASON_SENT.call_once(|| {
        ardia_telemetry::counts::register_source(|consent| {
            let mut kept = MENU_SLEEP_KEPT_REASON.lock();
            match kept.take() {
                Some((noted, reason)) if noted.as_ref() == consent => {
                    serde_json::Map::from_iter([(
                        "menu_sleep_kept_reason".to_owned(),
                        json!(reason),
                    )])
                }
                other => {
                    *kept = other;
                    serde_json::Map::new()
                }
            }
        });
    });
    *MENU_SLEEP_KEPT_REASON.lock() = Some((consent.cloned(), reason));
}

pub fn only_automatic_protections(kept_by: &[i32]) -> bool {
    !kept_by.is_empty()
        && kept_by
            .iter()
            .all(|code| OVERRIDDEN_BY_ASKING.contains(code))
}

pub fn battery_saver_wanted(
    when: BatterySaverWhen,
    system: Option<&SystemState>,
    low_battery_held: bool,
) -> (bool, bool) {
    let Some(system) = system.filter(|_| when != BatterySaverWhen::Never) else {
        return (false, false);
    };
    let low = when == BatterySaverWhen::LowBattery
        && system.on_battery
        && (low_battery_held
            || system
                .battery_level
                .is_some_and(|level| (level * 100.0).round() <= LOW_BATTERY_PERCENT));
    let on =
        system.low_power_mode || (system.on_battery && when == BatterySaverWhen::Unplugged) || low;
    (on, low)
}

pub fn memory_saver_request(settings: &Settings) -> Value {
    json!({
        "state": if settings.memory_saver { "on" } else { "off" },
        "aggressiveness": match settings.memory_saver_mode {
            MemorySaverMode::Moderate => "moderate",
            MemorySaverMode::Balanced => "balanced",
            MemorySaverMode::Maximum => "maximum",
        },
        "sites": settings.keep_active_sites,
    })
}

pub fn recent_reload_count(system: &SystemState) -> usize {
    let busy = system.on_battery
        || system.low_power_mode
        || system.memory_pressure != MemoryPressure::Normal;
    let gib = system.physical_memory as f64 / GIB;
    match () {
        _ if busy => 0,
        _ if gib >= 32.0 => 4,
        _ if gib >= 16.0 => 3,
        _ if gib >= 8.0 => 1,
        _ => 0,
    }
}

pub fn restored_lazily(tab: &Tab) -> bool {
    !tab.url.is_empty() && tab.page.kind == PageKind::Idle
}

pub fn new_tab_prewarms(state: &BrowserState, kind: WindowKind, tab: &TabId) -> bool {
    kind != WindowKind::LittleArdia
        && state.split_of(tab.as_str()).is_none()
        && state.settings.new_tab_opens() != NewTabOpens::CommandBar
}

pub fn is_blank_new_tab(tab: &Tab) -> bool {
    tab.url.is_empty() && tab.live.navigation.is_none() && tab.page.pending_restore().is_none()
}

pub fn keeps_hidden_page(tab: &Tab) -> bool {
    tab.page.has_page()
        && !tab.url.is_empty()
        && !tab.live.peek
        && !ardia_ui::pages::is_internal(&tab.url)
}

pub fn shown_everywhere(state: &BrowserState) -> HashSet<TabId> {
    state
        .windows
        .values()
        .filter(|window| window.kind.has_tabs())
        .flat_map(|window| crate::reconcile::shown_tabs(state, window))
        .collect()
}

pub fn recent_tabs_to_reload(
    state: &BrowserState,
    shown: &HashSet<TabId>,
    count: usize,
    now: Millis,
) -> Vec<TabId> {
    let since = now - RECENT_TABS_WITHIN_MS;
    let mut found: Vec<&Tab> = state
        .tabs
        .values()
        .map(|tab| &**tab)
        .filter(|tab| restored_lazily(tab) && !shown.contains(&tab.id))
        .filter(|tab| !ardia_ui::pages::is_internal(&tab.url) && tab.last_active_at >= since)
        .filter(|tab| {
            state
                .window(tab.window_id.as_str())
                .is_some_and(|window| window.profile_id == tab.profile_id)
        })
        .collect();
    found.sort_by_key(|tab| std::cmp::Reverse(tab.last_active_at));
    found
        .into_iter()
        .take(count)
        .map(|tab| tab.id.clone())
        .collect()
}

#[derive(Debug, Default)]
pub struct LifecycleBook {
    booted_at: Option<Instant>,
    cold_new_tabs: HashSet<TabId>,
    new_tabs_seen: HashMap<TabId, Instant>,
    new_tabs_this_pass: HashSet<TabId>,
    wake_due: Option<Instant>,
    pub(crate) system: Option<SystemState>,
    memory_saver_sent: Option<Value>,
    pub(crate) battery_saver: Option<bool>,
    battery_saver_when: Option<BatterySaverWhen>,
    low_battery_held: bool,
    seen_at: HashMap<TabId, Millis>,
    audible: HashSet<TabId>,
    last_audible_at: HashMap<TabId, Millis>,
    switches: HashMap<TabId, u32>,
    front: HashMap<WindowId, TabId>,
    ask_again_at: HashMap<TabId, Millis>,
    kept_at: HashMap<TabId, Millis>,
    last_sweep_at: Option<Millis>,
    last_pressure: MemoryPressure,
    slept_at: HashMap<TabId, (Millis, Option<Consent>)>,
    reopened_soon: HashMap<TabId, Option<Consent>>,
    unused_ask_again_at: HashMap<TabId, Millis>,
    unused_slot: Option<Millis>,
    on_screen: HashSet<TabId>,
    slept_by_hand: HashSet<TabId>,
    menu_sleeps: HashMap<TabId, (Millis, Option<Consent>)>,
    pub(crate) reopening: HashMap<TabId, Option<Consent>>,
    counted_vetoes: HashSet<(TabId, SleepVeto)>,
    counted_in: Option<Option<Consent>>,
    pub(crate) hover_wakes: crate::hover_wake::HoverWakes,
    pub(crate) history_bound: HashSet<TabId>,
    pub(crate) profiles: crate::idle_profiles::ProfileUnloading,
    pub(crate) busy: crate::busy_tabs::BusyBook,
}

impl LifecycleBook {
    pub fn boot(&mut self, now: Instant) {
        self.booted_at.get_or_insert(now);
    }

    fn settled(&self, now: Instant) -> bool {
        self.booted_at
            .is_some_and(|booted| now.duration_since(booted) >= LAUNCH_SETTLES_AFTER)
    }

    fn pressure_armed(&self, now: Instant) -> bool {
        self.booted_at
            .is_some_and(|booted| now.duration_since(booted) >= PRESSURE_ARMS_AFTER)
    }

    pub fn begin_pass(&mut self) {
        self.new_tabs_this_pass.clear();
    }

    pub fn end_pass(&mut self) {
        let seen = &self.new_tabs_this_pass;
        self.cold_new_tabs.retain(|tab| seen.contains(tab));
        self.new_tabs_seen.retain(|tab, _| seen.contains(tab));
    }

    pub fn new_tab_prewarm(&mut self, tab: &TabId, eligible: bool, now: Instant) -> NewTabPrewarm {
        if !eligible {
            return NewTabPrewarm::Hold;
        }
        self.new_tabs_this_pass.insert(tab.clone());
        if !self.settled(now) {
            self.cold_new_tabs.insert(tab.clone());
        }
        if self.cold_new_tabs.contains(tab) {
            return NewTabPrewarm::Hold;
        }
        let since = now.duration_since(*self.new_tabs_seen.entry(tab.clone()).or_insert(now));
        match NEW_TAB_PREWARM_DELAY.checked_sub(since) {
            Some(left) if !left.is_zero() => NewTabPrewarm::Wait(left),
            _ => NewTabPrewarm::Open,
        }
    }

    fn wants_wake_at(&mut self, due: Instant) -> bool {
        if self.wake_due.is_some_and(|pending| pending <= due) {
            return false;
        }
        self.wake_due = Some(due);
        true
    }

    pub fn note_front(&mut self, window: &WindowId, tab: &TabId) {
        if self.front.get(window) == Some(tab) {
            return;
        }
        self.front.insert(window.clone(), tab.clone());
        *self.switches.entry(tab.clone()).or_default() += 1;
    }

    pub fn note_audible(&mut self, playing: HashSet<TabId>, now: Millis) {
        for stopped in self.audible.difference(&playing) {
            self.last_audible_at.insert(stopped.clone(), now);
        }
        self.audible = playing;
    }

    pub fn note_veto(&mut self, tab: &TabId, veto: SleepVeto, consent: Option<&Consent>) {
        let Some(field) = veto_field(veto) else {
            return;
        };
        if !ardia_telemetry::still_valid(consent) {
            return;
        }
        if veto == SleepVeto::ReopenedSoon
            && !ardia_telemetry::still_valid(self.reopened_soon.get(tab).and_then(Option::as_ref))
        {
            return;
        }
        if self.counted_in.as_ref() != Some(&consent.cloned()) {
            self.counted_vetoes.clear();
            self.counted_in = Some(consent.cloned());
        }
        if self.counted_vetoes.insert((tab.clone(), veto)) {
            ardia_telemetry::counts::add_for(consent, field, 1);
        }
    }

    pub fn note_slept_over_budget(
        &mut self,
        tab: &TabId,
        now: Millis,
        pressure: MemoryPressure,
        consent: Option<&Consent>,
    ) {
        self.slept_at.insert(tab.clone(), (now, consent.cloned()));
        self.kept_at.remove(tab);
        ardia_telemetry::counts::add_for(consent, "tabs_slept_over_budget", 1);
        let under = match pressure {
            MemoryPressure::Warning => Some("tabs_slept_under_memory_warning"),
            MemoryPressure::Critical => Some("tabs_slept_under_memory_critical"),
            MemoryPressure::Normal => None,
        };
        if let Some(field) = under {
            ardia_telemetry::counts::add_for(consent, field, 1);
        }
    }

    pub fn note_tab_opened(&mut self, tab: &TabId, now: Millis) {
        let Some((at, consent)) = self.slept_at.remove(tab) else {
            return;
        };
        if now - at >= REOPENED_SOON_MS {
            return;
        }
        ardia_telemetry::counts::add_for(consent.as_ref(), "tabs_slept_over_budget_reopened", 1);
        self.reopened_soon.insert(tab.clone(), consent);
    }

    pub fn note_on_screen(&mut self, tab: &TabId, now: Millis) -> bool {
        self.seen_at.insert(tab.clone(), now);
        if !self.on_screen.insert(tab.clone()) {
            return false;
        }
        self.slept_by_hand.remove(tab);
        self.note_tab_opened(tab, now);
        true
    }

    pub fn note_off_screen(&mut self, tab: &TabId, now: Millis) {
        self.seen_at.insert(tab.clone(), now);
        self.on_screen.remove(tab);
    }

    pub fn on_screen_now(&self) -> &HashSet<TabId> {
        &self.on_screen
    }

    pub fn note_slept_by_hand(&mut self, tab: &TabId) {
        self.slept_by_hand.insert(tab.clone());
    }

    pub fn slept_by_hand(&self, tab: &TabId) -> bool {
        self.slept_by_hand.contains(tab)
    }

    pub fn note_menu_sleeps(&mut self, tabs: &[TabId], now: Millis, consent: Option<Consent>) {
        self.menu_sleeps
            .retain(|_, (at, _)| now - *at < MENU_SLEEP_SETTLES_MS);
        for tab in tabs {
            self.menu_sleeps.insert(tab.clone(), (now, consent.clone()));
        }
    }

    pub fn take_menu_sleep(&mut self, tab: &TabId, now: Millis) -> Option<Option<Consent>> {
        self.menu_sleeps
            .remove(tab)
            .filter(|(at, _)| now - *at < MENU_SLEEP_SETTLES_MS)
            .map(|(_, consent)| consent)
    }

    pub fn unused_sweep_due(&mut self, wanted: bool, now: Millis) -> bool {
        if !wanted {
            self.unused_slot = None;
            return false;
        }
        let slot = now.div_euclid(UNUSED_SWEEP_MS);
        let due = self.unused_slot.is_some_and(|last| slot > last);
        if due || self.unused_slot.is_none() {
            self.unused_slot = Some(slot);
        }
        due
    }

    fn forget_missing(&mut self, state: &BrowserState, now: Millis) {
        let listed = |tab: &TabId| state.tab(tab.as_str()).is_some();
        self.slept_at.retain(|tab, _| listed(tab));
        self.reopened_soon.retain(|tab, _| listed(tab));
        self.unused_ask_again_at
            .retain(|tab, at| listed(tab) && *at > now);
        self.on_screen.retain(|tab| listed(tab));
        self.slept_by_hand.retain(|tab| listed(tab));
        self.reopening.retain(|tab, _| listed(tab));
        self.counted_vetoes.retain(|(tab, _)| listed(tab));
        self.seen_at.retain(|tab, _| listed(tab));
        self.last_audible_at.retain(|tab, _| listed(tab));
        self.switches.retain(|tab, _| listed(tab));
        self.ask_again_at.retain(|tab, at| listed(tab) && *at > now);
        self.kept_at
            .retain(|tab, at| listed(tab) && now - *at < KEPT_RECENTLY_MS);
    }
}

fn delay_then(
    me: Weak<AppCoordinator>,
    wait: Duration,
    job: impl FnOnce(&AppCoordinator) + Send + 'static,
) {
    if let Some(me) = me.upgrade() {
        me.later_under(
            "ardia-tab-lifecycle",
            crate::counted::token(),
            wait,
            move |me| {
                if !me.is_shutting_down() {
                    job(me);
                }
            },
        );
    }
}

impl AppCoordinator {
    pub(crate) fn start_tab_lifecycle(&self) {
        let fresh = {
            let mut bridge = self.bridge.lock();
            let fresh = bridge.lifecycle.booted_at.is_none();
            bridge.lifecycle.boot(Instant::now());
            fresh
        };
        if !fresh {
            return;
        }
        let system = crate::system_state::read();
        self.bridge.lock().lifecycle.system = Some(system);
        self.push_memory_saver();
        self.update_battery_saver(false, true);
        self.load_profiles_eagerly();
        delay_then(self.weak(), RECENT_TABS_AFTER, Self::reload_recent_tabs);
        let me = self.weak();
        let spawned = std::thread::Builder::new()
            .name("ardia-tab-lifecycle-tick".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(LIFECYCLE_TICK);
                    let Some(coordinator) = me.upgrade() else {
                        return;
                    };
                    if coordinator.is_shutting_down() {
                        continue;
                    }
                    coordinator.post(Self::lifecycle_tick);
                }
            });
        if let Err(problem) = spawned {
            log::warn!("tabs won't sleep on their own: {problem}");
        }
    }

    pub(crate) fn new_tab_page_ready(
        &self,
        state: &BrowserState,
        window: &BrowserWindow,
        tab: &TabId,
    ) -> bool {
        let Some(listed) = state.tab(tab.as_str()) else {
            return true;
        };
        if !self.config.delays_new_tab_pages
            || !is_blank_new_tab(listed)
            || self.engine_tab(tab).is_some()
        {
            return true;
        }
        let eligible = new_tab_prewarms(state, window.kind, tab);
        let now = Instant::now();
        let decision = self
            .bridge
            .lock()
            .lifecycle
            .new_tab_prewarm(tab, eligible, now);
        match decision {
            NewTabPrewarm::Open => true,
            NewTabPrewarm::Hold => false,
            NewTabPrewarm::Wait(left) => {
                let due = now + left;
                if self.bridge.lock().lifecycle.wants_wake_at(due) {
                    delay_then(self.weak(), left, |coordinator| {
                        coordinator.bridge.lock().lifecycle.wake_due = None;
                        coordinator.mark_dirty();
                    });
                }
                false
            }
        }
    }

    pub(crate) fn note_front_tab(&self, window: &WindowId, tab: &TabId) {
        self.bridge.lock().lifecycle.note_front(window, tab);
    }

    fn reload_recent_tabs(&self) {
        let Some(system) = self.bridge.lock().lifecycle.system else {
            return;
        };
        let state = self.store().snapshot();
        let shown = shown_everywhere(&state);
        let ids = recent_tabs_to_reload(
            &state,
            &shown,
            recent_reload_count(&system),
            ardia_state::store::now_ms(),
        );
        for (index, tab) in ids.into_iter().enumerate() {
            let wait = RECENT_TABS_STEP * (index as u32 + 1);
            delay_then(self.weak(), wait, move |coordinator| {
                coordinator.wake_restored_tab(&tab);
            });
        }
    }

    fn wake_restored_tab(&self, tab: &TabId) {
        let state = self.store().snapshot();
        let Some(listed) = state.tab(tab.as_str()) else {
            return;
        };
        if !restored_lazily(listed) || ardia_state::pin_share::holder_of(&state, tab).is_some() {
            return;
        }
        self.mark_page_awake(listed);
    }

    pub(crate) fn mark_page_awake(&self, listed: &Tab) {
        self.dispatch_quietly(Action::UpdatePage {
            tab: listed.id.clone(),
            update: PageUpdate {
                url: Some(listed.url.clone()),
                ..PageUpdate::default()
            },
        });
        self.mark_dirty();
    }

    pub(crate) fn push_memory_saver(&self) {
        let Some(engine) = self.engine().filter(|engine| engine.is_started()) else {
            return;
        };
        let state = self.store().snapshot();
        let request = memory_saver_request(&state.settings);
        if self.bridge.lock().lifecycle.memory_saver_sent.as_ref() == Some(&request) {
            return;
        }
        let Some(folder) = state
            .profile_order
            .iter()
            .filter(|profile| !profile.is_incognito() && self.engine_profile(profile).is_some())
            .find_map(|profile| self.service_profile_dir(profile))
        else {
            return;
        };
        self.bridge.lock().lifecycle.memory_saver_sent = Some(request.clone());
        let reply = engine.call_service("ac_memory_saver", &folder, &request.to_string());
        let me = self.weak();
        self.spawn(async move {
            if let Err(problem) = reply.await {
                log::debug!("Memory Saver didn't take the settings: {problem}");
                if let Some(me) = me.upgrade() {
                    me.bridge.lock().lifecycle.memory_saver_sent = None;
                }
            }
        });
    }

    pub(crate) fn note_lifecycle_settings(&self) {
        self.push_memory_saver();
        self.note_busy_settings(&self.store().snapshot());
        let when = self.store().snapshot().settings.battery_saver_when;
        let changed = {
            let mut bridge = self.bridge.lock();
            let before = bridge.lifecycle.battery_saver_when.replace(when);
            let changed = before.is_some_and(|before| before != when);
            if changed {
                bridge.lifecycle.low_battery_held = false;
            }
            changed
        };
        if changed {
            self.update_battery_saver(false, false);
        }
    }

    fn update_battery_saver(&self, announce: bool, push_always: bool) {
        let state = self.store().snapshot();
        let (on, changed) = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            book.battery_saver_when
                .get_or_insert(state.settings.battery_saver_when);
            let (on, held) = battery_saver_wanted(
                state.settings.battery_saver_when,
                book.system.as_ref(),
                book.low_battery_held,
            );
            book.low_battery_held = held;
            let before = book.battery_saver.replace(on);
            (on, before.is_some_and(|before| before != on))
        };
        if !changed && !push_always {
            return;
        }
        if let Some(engine) = self.engine().filter(|engine| engine.is_started()) {
            let reply = engine.call_service(
                "ac_battery_saver",
                "",
                &json!({ "mode": if on { "on" } else { "off" } }).to_string(),
            );
            self.spawn(async move {
                if let Err(problem) = reply.await {
                    log::debug!("Battery Saver didn't switch: {problem}");
                }
            });
        }
        if !announce || !changed {
            return;
        }
        let Some(window) = state
            .focus_order
            .iter()
            .find(|w| state.window(w.as_str()).is_some_and(|w| w.kind.has_tabs()))
            .cloned()
        else {
            return;
        };
        let now = ardia_state::store::now_ms();
        let (message, icon) = if on {
            ("Battery Saver Mode Activated", "battery.25")
        } else {
            ("Battery Saver Mode Deactivated", "battery.100.bolt")
        };
        self.dispatch_quietly(Action::PushToast {
            window,
            toast: Toast {
                id: now.max(0) as u64,
                kind: ToastKind::Info,
                message: message.to_owned(),
                action: None,
                icon: Some(icon.to_owned()),
                created_at: now,
                expires_at: Some(now + 6_000),
            },
        });
    }

    fn lifecycle_tick(&self) {
        let system = crate::system_state::read();
        let now = ardia_state::store::now_ms();
        let state = self.store().snapshot();
        let playing: HashSet<TabId> = {
            let bridge = self.bridge.lock();
            state
                .tabs
                .values()
                .filter(|tab| {
                    tab.live.audible
                        || bridge
                            .media
                            .book
                            .sessions
                            .get(&tab.id)
                            .is_some_and(|session| session.now.is_playing())
                })
                .map(|tab| tab.id.clone())
                .collect()
        };
        let pressure_rose = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            book.system = Some(system);
            book.note_audible(playing, now);
            let before = std::mem::replace(&mut book.last_pressure, system.memory_pressure);
            before != system.memory_pressure && system.memory_pressure != MemoryPressure::Normal
        };
        if pressure_rose {
            log::info!(
                "memory pressure is {}, so hidden tabs sleep sooner",
                system.memory_pressure.name()
            );
            if let Some(field) = pressure_field(system.memory_pressure) {
                ardia_telemetry::counts::count(field);
            }
        }
        self.update_battery_saver(true, false);
        self.push_memory_saver();
        self.sweep_if_due(&state, now, pressure_rose);
        self.sweep_unused_if_due(now);
        self.tend_hover_wakes(&self.store().snapshot(), now);
        self.tend_profiles(&state, now);
        self.tend_busy_tabs(&state, now);
    }

    fn sleep_facts(
        &self,
        state: &BrowserState,
        tab: &Tab,
        shown: &HashSet<TabId>,
    ) -> TabSleepFacts {
        let bridge = self.bridge.lock();
        let book = &bridge.lifecycle;
        let capturing = bridge
            .media_access
            .get(&tab.id)
            .is_some_and(|access| access.camera || access.microphone || access.screen);
        let playing = book.audible.contains(&tab.id);
        let lowered = tab.url.to_ascii_lowercase();
        TabSleepFacts {
            id: tab.id.clone(),
            sleepable: (lowered.starts_with("http://") || lowered.starts_with("https://"))
                && state.tab(tab.id.as_str()).is_some(),
            shown: shown.contains(&tab.id),
            cli_session: crate::control_tabs::held_by_cli(&tab.id),
            last_seen_at: tab
                .last_active_at
                .max(book.seen_at.get(&tab.id).copied().unwrap_or(0)),
            switches: book.switches.get(&tab.id).copied().unwrap_or(0),
            audible: playing || tab.live.audible,
            last_audible_at: book.last_audible_at.get(&tab.id).copied().unwrap_or(0),
            call: capturing,
            picture_in_picture: bridge.media.book.pip_open.contains(&tab.id),
            loading: tab.live.loading,
            ask_again_at: book.ask_again_at.get(&tab.id).copied().unwrap_or(0),
            reopened_soon: book.reopened_soon.contains_key(&tab.id),
        }
    }

    fn awake_engine_tabs(&self, state: &BrowserState) -> Vec<(Tab, EngineTabId)> {
        let bridge = self.bridge.lock();
        bridge
            .tabs
            .iter()
            .filter_map(|(tab, engine_tab)| {
                let listed = state.tab(tab.as_str())?;
                let asleep = matches!(listed.page.kind, PageKind::Asleep | PageKind::Frozen { .. })
                    || bridge
                        .applied
                        .get(tab)
                        .is_some_and(|applied| applied.asleep);
                (!asleep).then(|| ((**listed).clone(), *engine_tab))
            })
            .collect()
    }

    fn sweep_if_due(&self, state: &BrowserState, now: Millis, pressure_rose: bool) {
        let (rules, armed) = {
            let bridge = self.bridge.lock();
            (
                sleep_rules(&state.settings, bridge.lifecycle.system.as_ref()),
                bridge.lifecycle.pressure_armed(Instant::now()),
            )
        };
        let Some(rules) = rules else {
            return;
        };
        let awake = self.awake_engine_tabs(state);
        if awake.len() <= rules.tabs {
            return;
        }
        if rules.pressure != MemoryPressure::Normal && !armed {
            return;
        }
        {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            let due = book
                .last_sweep_at
                .is_none_or(|at| now - at >= rules.every_ms || pressure_rose);
            if !due {
                return;
            }
            book.last_sweep_at = Some(now);
        }
        self.sweep(state, &awake, &rules, now);
    }

    fn sweep(
        &self,
        state: &BrowserState,
        awake: &[(Tab, EngineTabId)],
        rules: &SleepRules,
        now: Millis,
    ) {
        let Some(engine) = self.engine().filter(|engine| engine.is_started()) else {
            return;
        };
        let shown_ids: Vec<TabId> = shown_everywhere(state).into_iter().collect();
        let shown: HashSet<TabId> = ardia_state::pin_share::with_shared_family(state, &shown_ids)
            .into_iter()
            .collect();
        {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            for tab in &shown {
                book.seen_at.insert(tab.clone(), now);
            }
            book.forget_missing(state, now);
        }
        let facts: Vec<TabSleepFacts> = awake
            .iter()
            .map(|(tab, _)| self.sleep_facts(state, tab, &shown))
            .collect();
        let plan = tabs_to_sleep(&facts, now, rules);
        let consent = crate::counted::token();
        let asking: Vec<TabId> = {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            for (tab, veto) in &plan.vetoed {
                book.note_veto(tab, *veto, consent.as_ref());
            }
            let kept = &book.kept_at;
            let (fresh, again): (Vec<TabId>, Vec<TabId>) = plan
                .sleep
                .iter()
                .cloned()
                .partition(|tab| !kept.contains_key(tab));
            let asking: Vec<TabId> = fresh
                .into_iter()
                .chain(again)
                .take(rules.per_tick)
                .collect();
            let skipped_loading = plan
                .vetoed
                .iter()
                .filter(|(_, veto)| *veto == SleepVeto::Loading)
                .count();
            let passed_on = plan
                .sleep
                .iter()
                .take(rules.per_tick)
                .filter(|tab| !asking.contains(tab))
                .count();
            ardia_telemetry::counts::add_for(
                consent.as_ref(),
                "tabs_over_budget_skipped_loading",
                skipped_loading as u64,
            );
            ardia_telemetry::counts::add_for(
                consent.as_ref(),
                "tabs_over_budget_asks_passed_on",
                passed_on as u64,
            );
            asking
        };
        let hidden_seconds = rules.hidden_ms as f64 / 1000.0;
        for tab in asking {
            let Some(engine_tab) = self.engine_tab(&tab) else {
                continue;
            };
            let answer = engine.sleep_if_hidden(engine_tab, hidden_seconds);
            if matches!(&answer, Ok(kept_by) if kept_by.is_empty()) {
                self.mark_slept(&tab);
            }
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            match answer {
                Ok(kept_by) if kept_by.is_empty() => {
                    book.note_slept_over_budget(&tab, now, rules.pressure, consent.as_ref());
                    log::debug!("{tab} slept: more tabs were awake than Memory Saver keeps");
                }
                Ok(kept_by) if engine_veto(&kept_by) == Some(SleepVeto::RecentlySeen) => {
                    book.seen_at.insert(tab, now);
                }
                answer => {
                    if let Some(veto) = answer.ok().as_deref().and_then(engine_veto) {
                        book.note_veto(&tab, veto, consent.as_ref());
                    }
                    book.ask_again_at.insert(tab.clone(), now + ASK_AGAIN_MS);
                    book.kept_at.insert(tab, now);
                }
            }
        }
    }

    pub(crate) fn mark_slept(&self, tab: &TabId) {
        self.bridge
            .lock()
            .applied
            .entry(tab.clone())
            .or_default()
            .asleep = true;
        self.dispatch_quietly(Action::SleepTabs {
            tabs: vec![tab.clone()],
        });
    }

    fn sweep_unused_if_due(&self, now: Millis) {
        let state = self.store().snapshot();
        let wanted = unused_after_ms(&state.settings).is_some();
        if self.bridge.lock().lifecycle.unused_sweep_due(wanted, now) {
            self.sleep_unused_tabs(now);
        }
    }

    fn unused_candidate(&self, tab: &TabId) -> Option<(Tab, EngineTabId)> {
        let state = self.store().snapshot();
        let listed = state.tab(tab.as_str())?;
        if !listed.page.has_page() {
            return None;
        }
        self.awake_engine_tabs(&state)
            .into_iter()
            .find(|(awake, _)| awake.id == *tab)
    }

    fn unused_facts(
        &self,
        state: &BrowserState,
        tab: &Tab,
        shown: &HashSet<TabId>,
    ) -> TabSleepFacts {
        let mut facts = self.sleep_facts(state, tab, shown);
        facts.ask_again_at = self
            .bridge
            .lock()
            .lifecycle
            .unused_ask_again_at
            .get(&tab.id)
            .copied()
            .unwrap_or(0);
        facts
    }

    pub(crate) fn sleep_unused_tabs(&self, now: Millis) -> Vec<TabId> {
        let state = self.store().snapshot();
        let Some(planned) = unused_after_ms(&state.settings) else {
            return Vec::new();
        };
        let Some(engine) = self.engine().filter(|engine| engine.is_started()) else {
            return Vec::new();
        };
        let consent = crate::counted::token();
        let shown = self.shown_family(&state);
        {
            let mut bridge = self.bridge.lock();
            let book = &mut bridge.lifecycle;
            for tab in &shown {
                book.seen_at.insert(tab.clone(), now);
            }
            book.forget_missing(&state, now);
        }
        let facts: Vec<TabSleepFacts> = self
            .awake_engine_tabs(&state)
            .iter()
            .filter(|(tab, _)| tab.page.has_page())
            .map(|(tab, _)| self.unused_facts(&state, tab, &shown))
            .collect();
        let plan = unused_tabs_to_sleep(&facts, now, planned);
        {
            let mut bridge = self.bridge.lock();
            for (tab, veto) in &plan.vetoed {
                bridge.lifecycle.note_veto(tab, *veto, consent.as_ref());
            }
        }
        let mut slept = Vec::new();
        for tab in plan.sleep.into_iter().take(SLEEPS_PER_TICK) {
            let Some(after_ms) = unused_after_ms(&self.store().snapshot().settings) else {
                break;
            };
            let Some((listed, engine_tab)) = self.unused_candidate(&tab) else {
                continue;
            };
            let fresh = self.store().snapshot();
            let fresh_shown = self.shown_family(&fresh);
            let recheck = unused_tabs_to_sleep(
                &[self.unused_facts(&fresh, &listed, &fresh_shown)],
                now,
                after_ms,
            );
            if recheck.sleep.is_empty() {
                if let Some((_, veto)) = recheck.vetoed.first() {
                    self.bridge
                        .lock()
                        .lifecycle
                        .note_veto(&tab, *veto, consent.as_ref());
                }
                continue;
            }
            let seconds = after_ms as f64 / 1000.0;
            let answer = engine
                .sleep_if_unused(engine_tab, seconds)
                .or_else(|_| engine.sleep_if_hidden(engine_tab, seconds));
            let Ok(kept_by) = answer else {
                continue;
            };
            let past_soft_keeps = slept_past_soft_keeps(&kept_by);
            if !kept_by.is_empty() && !past_soft_keeps {
                let mut bridge = self.bridge.lock();
                let book = &mut bridge.lifecycle;
                match engine_veto(&kept_by) {
                    Some(SleepVeto::RecentlySeen) => {
                        book.seen_at.insert(tab, now);
                    }
                    veto => {
                        if let Some(veto) = veto {
                            book.note_veto(&tab, veto, consent.as_ref());
                        }
                        book.unused_ask_again_at.insert(tab, now + ASK_AGAIN_MS);
                    }
                }
                continue;
            }
            self.mark_slept(&tab);
            let counted = |field| ardia_telemetry::counts::add_for(consent.as_ref(), field, 1);
            counted("tabs_slept_unused");
            if listed.is_pinned() {
                counted("pinned_tabs_slept_unused");
            }
            if past_soft_keeps {
                counted("tabs_slept_unused_past_soft_keeps");
            }
            log::debug!("{tab} slept: unused longer than Sleep tabs unused for");
            slept.push(tab);
        }
        slept
    }

    pub(crate) fn tab_in_use(&self, tab: &Tab) -> bool {
        let bridge = self.bridge.lock();
        tab.live.audible
            || bridge
                .media
                .book
                .sessions
                .get(&tab.id)
                .is_some_and(|session| session.now.is_playing())
            || bridge.media.book.pip_open.contains(&tab.id)
            || bridge
                .media_access
                .get(&tab.id)
                .is_some_and(|access| access.camera || access.microphone || access.screen)
    }

    pub(crate) fn sleep_when_asked(
        &self,
        listed: &Tab,
        engine_tab: EngineTabId,
        engine: &std::sync::Arc<dyn BrowserEngine>,
    ) -> bool {
        let mut past_automatic = false;
        let kept_by: Option<&'static str> = if self.tab_in_use(listed) {
            Some("playingOrSharing")
        } else {
            match engine.sleep_if_hidden(engine_tab, 0.0) {
                Ok(kept_by) if kept_by.is_empty() => None,
                Ok(kept_by) if only_automatic_protections(&kept_by) => {
                    past_automatic = engine.discard(engine_tab).unwrap_or(false);
                    (!past_automatic).then_some("other")
                }
                Ok(kept_by) => Some(kept_awake_reason(&kept_by)),
                Err(_) => Some("noPage"),
            }
        };
        let slept = kept_by.is_none();
        let from_menu = self
            .bridge
            .lock()
            .lifecycle
            .take_menu_sleep(&listed.id, ardia_state::store::now_ms());
        if let Some(consent) = from_menu {
            if let Some(reason) = kept_by {
                ardia_telemetry::counts::add_for(consent.as_ref(), "menu_sleeps_kept_awake", 1);
                note_menu_sleep_kept_reason(consent.as_ref(), reason);
            }
            if past_automatic {
                ardia_telemetry::counts::add_for(consent.as_ref(), "menu_sleeps_past_automatic", 1);
            }
        }
        if slept {
            self.bridge.lock().lifecycle.note_slept_by_hand(&listed.id);
        } else {
            log::info!("{} stays awake: it's busy", listed.id);
            self.mark_page_awake(listed);
        }
        slept
    }
}

pub fn pressure_field(pressure: MemoryPressure) -> Option<&'static str> {
    match pressure {
        MemoryPressure::Warning => Some("memory_pressure_warnings"),
        MemoryPressure::Critical => Some("memory_pressure_criticals"),
        MemoryPressure::Normal => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ardia_state::model::TabPage;
    use ardia_state::{ProfileId, WindowId};

    fn system(gib: u64) -> SystemState {
        SystemState {
            physical_memory: gib << 30,
            ..SystemState::default()
        }
    }

    fn facts(id: &str, seen: Millis) -> TabSleepFacts {
        TabSleepFacts {
            id: TabId::new(id),
            sleepable: true,
            shown: false,
            last_seen_at: seen,
            switches: 0,
            audible: false,
            last_audible_at: 0,
            call: false,
            picture_in_picture: false,
            loading: false,
            ask_again_at: 0,
            cli_session: false,
            reopened_soon: false,
        }
    }

    #[test]
    fn memory_saver_keeps_as_many_tabs_as_the_old_app() {
        let mut settings = Settings::default();
        let rules = sleep_rules(&settings, Some(&system(16))).unwrap();
        assert_eq!(
            (rules.tabs, rules.hidden_ms, rules.every_ms),
            (16, 60 * MINUTE_MS, MINUTE_MS)
        );
        settings.memory_saver_mode = MemorySaverMode::Maximum;
        let tight = SystemState {
            memory_pressure: MemoryPressure::Critical,
            ..system(8)
        };
        let rules = sleep_rules(&settings, Some(&tight)).unwrap();
        assert_eq!(
            (rules.tabs, rules.hidden_ms, rules.every_ms),
            (5, 2 * MINUTE_MS, 10_000)
        );
        settings.memory_saver = false;
        assert!(sleep_rules(&settings, Some(&system(8))).is_none());
    }

    #[test]
    fn the_oldest_unseen_tabs_over_the_budget_sleep_first() {
        let rules = SleepRules {
            tabs: 2,
            hidden_ms: 60 * MINUTE_MS,
            pressure: MemoryPressure::Normal,
            per_tick: 4,
            every_ms: MINUTE_MS,
        };
        let now = 1_000 * MINUTE_MS;
        let mut playing = facts("playing", now - 500 * MINUTE_MS);
        playing.audible = true;
        let awake = vec![
            facts("fresh", now - MINUTE_MS),
            facts("old", now - 300 * MINUTE_MS),
            facts("older", now - 400 * MINUTE_MS),
            playing,
            facts("recent", now - 2 * MINUTE_MS),
        ];
        let plan = tabs_to_sleep(&awake, now, &rules);
        assert_eq!(plan.sleep, vec![TabId::new("older"), TabId::new("old")]);
        assert_eq!(
            plan.vetoed,
            vec![(TabId::new("playing"), SleepVeto::Audible)]
        );
    }

    #[test]
    fn engine_answers_pick_the_strongest_reason() {
        assert_eq!(engine_veto(&[]), None);
        assert_eq!(engine_veto(&[7, 5]), Some(SleepVeto::Audible));
        assert_eq!(engine_veto(&[7]), Some(SleepVeto::RecentlySeen));
        assert_eq!(engine_veto(&[999]), Some(SleepVeto::Other));
        assert!(only_automatic_protections(&[6, 7, 101]));
        assert!(!only_automatic_protections(&[7, 5]));
        assert!(!only_automatic_protections(&[]));
    }

    #[test]
    fn battery_saver_follows_the_setting_and_holds_low_battery() {
        let unplugged = SystemState {
            on_battery: true,
            battery_level: Some(0.19),
            ..system(16)
        };
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::LowBattery, Some(&unplugged), false),
            (true, true)
        );
        let charged = SystemState {
            battery_level: Some(0.5),
            ..unplugged
        };
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::LowBattery, Some(&charged), true),
            (true, true)
        );
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::LowBattery, Some(&charged), false),
            (false, false)
        );
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::Unplugged, Some(&charged), false),
            (true, false)
        );
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::Never, Some(&unplugged), true),
            (false, false)
        );
        assert_eq!(
            battery_saver_wanted(BatterySaverWhen::LowBattery, None, true),
            (false, false)
        );
    }

    #[test]
    fn recent_tabs_reload_by_memory_like_the_old_app() {
        assert_eq!(recent_reload_count(&system(48)), 4);
        assert_eq!(recent_reload_count(&system(24)), 3);
        assert_eq!(recent_reload_count(&system(8)), 1);
        assert_eq!(recent_reload_count(&system(4)), 0);
        let unplugged = SystemState {
            on_battery: true,
            ..system(48)
        };
        assert_eq!(recent_reload_count(&unplugged), 0);
    }

    #[test]
    fn a_new_tab_shown_at_launch_gets_no_page_until_it_is_shown_again() {
        let start = Instant::now();
        let mut book = LifecycleBook::default();
        book.boot(start);
        let tab = TabId::new("new");
        book.begin_pass();
        assert_eq!(book.new_tab_prewarm(&tab, true, start), NewTabPrewarm::Hold);
        book.end_pass();
        let later = start + Duration::from_secs(5);
        book.begin_pass();
        assert_eq!(book.new_tab_prewarm(&tab, true, later), NewTabPrewarm::Hold);
        book.end_pass();
        book.begin_pass();
        book.end_pass();
        book.begin_pass();
        assert_eq!(
            book.new_tab_prewarm(&tab, true, later),
            NewTabPrewarm::Wait(NEW_TAB_PREWARM_DELAY)
        );
        book.end_pass();
        book.begin_pass();
        assert_eq!(
            book.new_tab_prewarm(&tab, true, later + NEW_TAB_PREWARM_DELAY),
            NewTabPrewarm::Open
        );
        assert_eq!(
            book.new_tab_prewarm(&TabId::new("split"), false, later),
            NewTabPrewarm::Hold
        );
    }

    #[test]
    fn a_blank_tab_gets_no_prewarmed_page_while_new_tab_opens_the_bar() {
        let tab = TabId::new("blank");
        let mut state = BrowserState::default();
        assert!(new_tab_prewarms(&state, WindowKind::Main, &tab));
        std::sync::Arc::make_mut(&mut state.settings).minimalism_mode = true;
        assert!(
            !new_tab_prewarms(&state, WindowKind::Main, &tab),
            "minimalism makes ⌘T open the bar, so a blank tab stays an empty card"
        );
        let settings = std::sync::Arc::make_mut(&mut state.settings);
        settings.minimalism_mode = false;
        settings.new_tab_opens = NewTabOpens::CommandBar;
        assert!(!new_tab_prewarms(&state, WindowKind::Main, &tab));
    }

    #[test]
    fn only_loaded_web_pages_stay_loaded_while_hidden() {
        let tab = |url: &str, page: TabPage| {
            let mut t = Tab::new(
                TabId::new("t"),
                WindowId::new("w"),
                ProfileId::new("p"),
                url,
                0,
            );
            t.page = page;
            t
        };
        assert!(keeps_hidden_page(&tab(
            "https://a.example/",
            TabPage::LOADED
        )));
        assert!(!keeps_hidden_page(&tab(
            "https://a.example/",
            TabPage::IDLE
        )));
        assert!(!keeps_hidden_page(&tab(
            "https://a.example/",
            TabPage::ASLEEP
        )));
        assert!(!keeps_hidden_page(&tab("ardia://history", TabPage::LOADED)));
        assert!(!keeps_hidden_page(&tab("", TabPage::LOADED)));
        let mut peek = tab("https://a.example/", TabPage::LOADED);
        peek.live.peek = true;
        assert!(!keeps_hidden_page(&peek));
    }

    #[test]
    fn switches_count_each_time_a_tab_comes_to_the_front() {
        let mut book = LifecycleBook::default();
        let window = WindowId::new("w");
        let (a, b) = (TabId::new("a"), TabId::new("b"));
        book.note_front(&window, &a);
        book.note_front(&window, &a);
        book.note_front(&window, &b);
        book.note_front(&window, &a);
        assert_eq!(book.switches.get(&a), Some(&2));
        assert_eq!(book.switches.get(&b), Some(&1));
    }

    #[test]
    fn only_recent_lazy_web_tabs_in_the_window_profile_reload() {
        let now = 100 * RECENT_TABS_WITHIN_MS;
        let window = WindowId::new("w");
        let profile = ProfileId::new("p");
        let other = ProfileId::new("o");
        let tab = |id: &str, url: &str, at: Millis, profile: &ProfileId, page: TabPage| {
            let mut t = Tab::new(TabId::new(id), window.clone(), profile.clone(), url, at);
            t.last_active_at = at;
            t.page = page;
            t
        };
        let tabs = [
            tab(
                "newest",
                "https://a.example/",
                now - 10,
                &profile,
                TabPage::IDLE,
            ),
            tab(
                "asleep",
                "https://b.example/",
                now - 5,
                &profile,
                TabPage::ASLEEP,
            ),
            tab(
                "loaded",
                "https://c.example/",
                now - 5,
                &profile,
                TabPage::LOADED,
            ),
            tab(
                "other",
                "https://d.example/",
                now - 5,
                &other,
                TabPage::IDLE,
            ),
            tab(
                "stale",
                "https://e.example/",
                now - RECENT_TABS_WITHIN_MS - 1,
                &profile,
                TabPage::IDLE,
            ),
            tab(
                "internal",
                "ardia://history",
                now - 1,
                &profile,
                TabPage::IDLE,
            ),
            tab("empty", "", now - 1, &profile, TabPage::IDLE),
            tab(
                "second",
                "https://f.example/",
                now - 20,
                &profile,
                TabPage::IDLE,
            ),
            tab(
                "shown",
                "https://g.example/",
                now - 1,
                &profile,
                TabPage::IDLE,
            ),
        ];
        let mut state = BrowserState::default();
        let mut listed = BrowserWindow::new(window.clone(), WindowKind::Main, profile, 0);
        listed.tab_ids = tabs.iter().map(|t| t.id.clone()).collect();
        std::sync::Arc::make_mut(&mut state.windows)
            .insert(window.clone(), std::sync::Arc::new(listed));
        std::sync::Arc::make_mut(&mut state.tabs).extend(
            tabs.into_iter()
                .map(|t| (t.id.clone(), std::sync::Arc::new(t))),
        );
        let shown = HashSet::from([TabId::new("shown")]);
        assert_eq!(
            recent_tabs_to_reload(&state, &shown, 4, now),
            vec![TabId::new("newest"), TabId::new("second")]
        );
        assert_eq!(
            recent_tabs_to_reload(&state, &shown, 1, now),
            vec![TabId::new("newest")]
        );
    }

    #[test]
    fn the_budget_stops_at_each_modes_ceiling_so_a_big_mac_no_longer_keeps_a_tab_per_gib() {
        let tabs = |mode: MemorySaverMode, gib: u64| {
            let settings = Settings {
                memory_saver_mode: mode,
                ..Settings::default()
            };
            sleep_rules(&settings, Some(&system(gib))).unwrap().tabs
        };
        let balanced: Vec<usize> = [8, 16, 24, 32, 64, 128]
            .map(|gib| tabs(MemorySaverMode::Balanced, gib))
            .into();
        assert_eq!(balanced, vec![10, 16, 24, 24, 24, 24]);
        let moderate: Vec<usize> = [8, 16, 24, 32, 64]
            .map(|gib| tabs(MemorySaverMode::Moderate, gib))
            .into();
        assert_eq!(moderate, vec![20, 32, 48, 48, 48]);
        let maximum: Vec<usize> = [8, 16, 24, 32, 64]
            .map(|gib| tabs(MemorySaverMode::Maximum, gib))
            .into();
        assert_eq!(maximum, vec![5, 8, 12, 12, 12]);
    }

    #[test]
    fn a_tab_reopened_soon_after_the_budget_slept_it_is_kept_at_normal_pressure_only() {
        let now = 1_000 * MINUTE_MS;
        let normal = SleepRules {
            tabs: 2,
            hidden_ms: 30 * MINUTE_MS,
            pressure: MemoryPressure::Normal,
            per_tick: 4,
            every_ms: MINUTE_MS,
        };
        let reopened = TabSleepFacts {
            reopened_soon: true,
            ..facts("a", now - 120 * MINUTE_MS)
        };
        assert_eq!(
            sleep_veto(&reopened, now, &normal),
            Some(SleepVeto::ReopenedSoon)
        );
        let warning = SleepRules {
            pressure: MemoryPressure::Warning,
            hidden_ms: 5 * MINUTE_MS,
            ..normal
        };
        assert_eq!(sleep_veto(&reopened, now, &warning), None);
        let held = TabSleepFacts {
            cli_session: true,
            ..facts("b", now - 120 * MINUTE_MS)
        };
        assert_eq!(sleep_veto(&held, now, &normal), Some(SleepVeto::CliSession));
        let plan = tabs_to_sleep(
            &[
                reopened,
                facts("b", now - 90 * MINUTE_MS),
                facts("c", now - 60 * MINUTE_MS),
            ],
            now,
            &normal,
        );
        assert_eq!(plan.sleep, Vec::<TabId>::new());
        assert_eq!(
            plan.vetoed,
            vec![(TabId::new("a"), SleepVeto::ReopenedSoon)]
        );
    }

    #[test]
    fn sleep_tabs_unused_for_picks_every_tab_hidden_that_long_oldest_first_whatever_the_budget() {
        let now = 1_000 * MINUTE_MS;
        let mut old = facts("old", now - 300 * MINUTE_MS);
        old.switches = FREQUENT_SWITCHES;
        old.reopened_soon = true;
        let mut loud = facts("loud", now - 400 * MINUTE_MS);
        loud.audible = true;
        let mut shown = facts("shown", now - 500 * MINUTE_MS);
        shown.shown = true;
        let tabs = vec![
            facts("young", now - 30 * MINUTE_MS),
            old,
            facts("mid", now - 200 * MINUTE_MS),
            loud,
            shown,
        ];
        let plan = unused_tabs_to_sleep(&tabs, now, 120 * MINUTE_MS);
        assert_eq!(plan.sleep, vec![TabId::new("old"), TabId::new("mid")]);
        assert_eq!(
            plan.vetoed,
            vec![
                (TabId::new("shown"), SleepVeto::Shown),
                (TabId::new("loud"), SleepVeto::Audible)
            ]
        );
        assert!(
            unused_tabs_to_sleep(&tabs, now, 600 * MINUTE_MS)
                .sleep
                .is_empty()
        );
        let kept = TabSleepFacts {
            ask_again_at: now + 1,
            ..facts("t", now - 300 * MINUTE_MS)
        };
        assert_eq!(
            unused_tabs_to_sleep(&[kept], now, 60 * MINUTE_MS).vetoed,
            vec![(TabId::new("t"), SleepVeto::KeptRecently)]
        );
    }

    #[test]
    fn the_unused_wait_follows_the_setting_and_memory_saver_and_only_code_200_is_past_soft_keeps() {
        use ardia_state::settings::SleepUnusedTabsAfter as After;
        let wait = |after: After, on: bool| {
            unused_after_ms(&Settings {
                sleep_unused_tabs_after: after,
                memory_saver: on,
                ..Settings::default()
            })
        };
        let waits: Vec<Option<Millis>> = [
            After::Never,
            After::OneHour,
            After::FourHours,
            After::TwelveHours,
            After::OneDay,
        ]
        .map(|after| wait(after, true))
        .into();
        assert_eq!(
            waits,
            vec![
                None,
                Some(60 * MINUTE_MS),
                Some(240 * MINUTE_MS),
                Some(720 * MINUTE_MS),
                Some(1440 * MINUTE_MS)
            ]
        );
        assert_eq!(wait(After::OneHour, false), None);
        assert!(slept_past_soft_keeps(&[200]));
        for kept in [&[][..], &[13], &[25, 23, 13], &[200, 26], &[-1]] {
            assert!(!slept_past_soft_keeps(kept), "{kept:?}");
        }
    }

    #[test]
    fn the_unused_sweep_runs_on_its_own_five_minute_grid_and_stops_at_never() {
        let mut book = LifecycleBook::default();
        let start = 1_000 * UNUSED_SWEEP_MS + 10;
        assert!(!book.unused_sweep_due(true, start));
        assert!(!book.unused_sweep_due(true, start + UNUSED_SWEEP_MS - 20));
        assert!(book.unused_sweep_due(true, start + UNUSED_SWEEP_MS));
        assert!(!book.unused_sweep_due(true, start + UNUSED_SWEEP_MS + 5_000));
        assert!(!book.unused_sweep_due(false, start + 3 * UNUSED_SWEEP_MS));
        assert!(!book.unused_sweep_due(true, start + 3 * UNUSED_SWEEP_MS));
        assert!(book.unused_sweep_due(true, start + 4 * UNUSED_SWEEP_MS));
    }

    pub(crate) struct World {
        pub(crate) engine: std::sync::Arc<ardia_engine::MockBrowserEngine>,
        pub(crate) app: std::sync::Arc<AppCoordinator>,
        pub(crate) front: TabId,
        pub(crate) hidden: Vec<TabId>,
    }

    impl World {
        pub(crate) fn new(count: usize) -> World {
            use ardia_state::BrowserStore;
            use ardia_state::actions::NewTab;
            use ardia_state::ids::IdGen;
            use ardia_state::persistence::session::{LoadOptions, SessionData};
            let store = std::sync::Arc::new(BrowserStore::in_memory(
                BrowserState::from_session(
                    SessionData::fresh(LoadOptions::default()),
                    ardia_state::store::now_ms(),
                ),
                IdGen::with_launch("b5"),
            ));
            let engine = std::sync::Arc::new(ardia_engine::MockBrowserEngine::started());
            let shared: std::sync::Arc<dyn BrowserEngine> = engine.clone();
            let app = AppCoordinator::new(store, shared, crate::CoordinatorConfig::default());
            app.start();
            let window = app.store().snapshot().window_order[0].clone();
            app.dispatch_quietly(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some("https://front.example/".into()),
                    ..NewTab::default()
                },
            });
            let mut hidden = Vec::new();
            for index in 0..count {
                let url = format!("https://hidden-{index}.example/");
                app.dispatch_quietly(Action::NewTab {
                    window: window.clone(),
                    tab: NewTab {
                        url: Some(url.clone()),
                        background: true,
                        ..NewTab::default()
                    },
                });
                let id = app
                    .store()
                    .snapshot()
                    .tabs
                    .values()
                    .find(|tab| tab.url == url)
                    .map(|tab| tab.id.clone())
                    .expect("the hidden tab");
                hidden.push(id);
            }
            let world = World {
                front: app
                    .store()
                    .snapshot()
                    .window(window.as_str())
                    .and_then(|w| w.active_tab().cloned())
                    .expect("a front tab"),
                engine,
                app,
                hidden,
            };
            world.pump();
            {
                let mut bridge = world.app.bridge.lock();
                bridge.lifecycle.system = Some(SystemState {
                    physical_memory: 16 << 30,
                    ..SystemState::default()
                });
                bridge.lifecycle.battery_saver = Some(false);
            }
            for tab in &world.hidden {
                assert!(world.app.engine_tab(tab).is_some(), "{tab} has its page");
            }
            world
        }

        pub(crate) fn pump(&self) {
            for _ in 0..12 {
                if self.app.pump().rounds == 0 {
                    break;
                }
            }
        }

        pub(crate) fn engine_tab(&self, tab: &TabId) -> EngineTabId {
            self.app.engine_tab(tab).expect("an engine tab")
        }

        fn unused_after(&self, value: &str) {
            self.app.dispatch_quietly(Action::UpdateSettings {
                patch: ardia_state::settings::SettingsPatch::new()
                    .set("sleepUnusedTabsAfter", value),
                from_sync: false,
            });
        }

        fn seen(&self, tab: &TabId, at: Millis) {
            self.app
                .bridge
                .lock()
                .lifecycle
                .seen_at
                .insert(tab.clone(), at);
        }

        fn asleep(&self, tab: &TabId) -> bool {
            self.app
                .store()
                .snapshot()
                .tab(tab.as_str())
                .is_some_and(|t| t.page.is_asleep())
        }

        fn activate(&self, tab: &TabId) {
            self.app
                .dispatch_quietly(Action::ActivateTab { tab: tab.clone() });
            self.pump();
        }

        fn unused_asks(&self) -> Vec<(EngineTabId, f64)> {
            self.engine
                .take_calls()
                .into_iter()
                .filter_map(|call| match call {
                    ardia_engine::mock::MockCall::SleepIfUnused(tab, seconds) => {
                        Some((tab, seconds))
                    }
                    _ => None,
                })
                .collect()
        }
    }

    fn counted(consent: Option<&Consent>, field: &str) -> u64 {
        ardia_telemetry::counts::take(consent)
            .get(field)
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    fn taken(consent: Option<&Consent>) -> serde_json::Map<String, Value> {
        ardia_telemetry::counts::take(consent)
    }

    fn field(counts: &serde_json::Map<String, Value>, field: &str) -> u64 {
        counts.get(field).and_then(Value::as_u64).unwrap_or(0)
    }

    #[test]
    fn sleep_tabs_unused_for_asks_the_engine_to_check_and_sleep_each_tab_in_one_call_oldest_first_and_pinned_too()
     {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(3);
        let [pinned, busy, idle] = [&world.hidden[0], &world.hidden[1], &world.hidden[2]];
        let now = ardia_state::store::now_ms() + 16 * 60 * MINUTE_MS;
        world.seen(pinned, now - 5 * 60 * MINUTE_MS);
        world.seen(busy, now - 4 * 60 * MINUTE_MS);
        world.seen(idle, now - 3 * 60 * MINUTE_MS);
        world.app.dispatch_quietly(Action::SetPin {
            tab: pinned.clone(),
            pin: Some(ardia_state::model::TabPin::Row),
        });
        world.pump();
        world
            .engine
            .set_soft_keeps(world.engine_tab(pinned), vec![23, 13]);
        world
            .engine
            .simulate_capture(world.engine_tab(busy), true)
            .expect("capture");
        world.pump();
        world.engine.take_calls();
        taken(consent.as_ref());
        assert!(
            world.app.sleep_unused_tabs(now).is_empty(),
            "Never asks nothing"
        );
        assert!(world.unused_asks().is_empty());
        world.unused_after("1h");
        let slept = world.app.sleep_unused_tabs(now);
        assert_eq!(slept, vec![pinned.clone(), idle.clone()]);
        assert_eq!(
            world.unused_asks(),
            vec![
                (world.engine_tab(pinned), 3600.0),
                (world.engine_tab(idle), 3600.0)
            ],
            "oldest first, the call kept out by the app, and the engine checks the same wait"
        );
        assert!(world.asleep(pinned) && world.asleep(idle) && !world.asleep(busy));
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "tabs_slept_unused"), 2);
        assert_eq!(field(&counts, "pinned_tabs_slept_unused"), 1);
        assert_eq!(field(&counts, "tabs_slept_unused_past_soft_keeps"), 1);
        assert_eq!(field(&counts, "sleep_kept_call"), 1);
        world.pump();
        assert!(
            world.app.sleep_unused_tabs(now + MINUTE_MS).is_empty(),
            "a slept tab is never asked twice"
        );
        assert!(world.unused_asks().is_empty());
        assert_eq!(
            counted(consent.as_ref(), "sleep_kept_call"),
            0,
            "once per tab"
        );
        drop(started);
    }

    #[test]
    fn an_engine_without_the_unused_tab_call_is_asked_the_plain_sleep_which_never_passes_a_keep() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let [kept, idle] = [&world.hidden[0], &world.hidden[1]];
        let now = ardia_state::store::now_ms() + 16 * 60 * MINUTE_MS;
        world.engine.set_sleeps_unused_natively(false);
        world
            .engine
            .set_soft_keeps(world.engine_tab(kept), vec![25]);
        world.unused_after("4h");
        taken(consent.as_ref());
        assert_eq!(world.app.sleep_unused_tabs(now), vec![idle.clone()]);
        assert!(!world.asleep(kept));
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "tabs_slept_unused"), 1);
        assert_eq!(field(&counts, "tabs_slept_unused_past_soft_keeps"), 0);
        assert_eq!(field(&counts, "sleep_kept_other"), 1);
        world.engine.set_sleeps_unused_natively(true);
        assert!(
            world.app.sleep_unused_tabs(now + MINUTE_MS).is_empty(),
            "the kept tab waits ten minutes before it's asked again"
        );
        drop(started);
    }

    #[test]
    fn a_budget_refusal_for_soft_keeps_doesnt_hold_back_sleep_tabs_unused_for() {
        let _started = crate::telemetry::test_client::start(true);
        let world = World::new(2);
        let now = ardia_state::store::now_ms() + 16 * 60 * MINUTE_MS;
        for tab in &world.hidden {
            world
                .engine
                .set_soft_keeps(world.engine_tab(tab), vec![13, 25]);
        }
        let state = world.app.store().snapshot();
        let awake = world.app.awake_engine_tabs(&state);
        let rules = SleepRules {
            tabs: 1,
            hidden_ms: 30 * MINUTE_MS,
            pressure: MemoryPressure::Normal,
            per_tick: 4,
            every_ms: MINUTE_MS,
        };
        world.app.sweep(&state, &awake, &rules, now);
        assert!(world.hidden.iter().all(|tab| !world.asleep(tab)));
        world.unused_after("1h");
        let mut slept = world.app.sleep_unused_tabs(now + 5 * MINUTE_MS);
        slept.sort();
        let mut both = world.hidden;
        both.sort();
        assert_eq!(slept, both);
    }

    #[test]
    fn reopen_protection_and_its_count_come_from_opening_the_tab_under_the_consent_of_its_sleep() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let now = ardia_state::store::now_ms() + 16 * 60 * MINUTE_MS;
        let [first, second] = [&world.hidden[0], &world.hidden[1]];
        world.seen(first, now - 3 * 60 * MINUTE_MS);
        world.seen(second, now - 2 * 60 * MINUTE_MS);
        let rules = SleepRules {
            tabs: 1,
            hidden_ms: 30 * MINUTE_MS,
            pressure: MemoryPressure::Normal,
            per_tick: 4,
            every_ms: MINUTE_MS,
        };
        let sweep = |at: Millis, rules: &SleepRules| {
            let state = world.app.store().snapshot();
            let awake = world.app.awake_engine_tabs(&state);
            world.app.sweep(&state, &awake, rules, at);
        };
        taken(consent.as_ref());
        sweep(now, &rules);
        assert!(world.asleep(first) && world.asleep(second));
        world.pump();
        world.activate(first);
        world.activate(&world.front);
        assert!(!world.asleep(first), "opening it loaded it again");
        world.seen(first, now - 3 * 60 * MINUTE_MS);
        sweep(now + 4 * MINUTE_MS, &rules);
        assert!(
            !world.asleep(first),
            "the opened tab is kept and nobody sleeps in its place"
        );
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "tabs_slept_over_budget"), 2);
        assert_eq!(field(&counts, "tabs_slept_over_budget_reopened"), 1);
        assert_eq!(field(&counts, "sleep_kept_reopened_soon"), 1);
        let warning = SleepRules {
            pressure: MemoryPressure::Warning,
            hidden_ms: 0,
            ..rules
        };
        world.app.bridge.lock().lifecycle.last_sweep_at = None;
        sweep(now + 6 * MINUTE_MS, &warning);
        assert!(world.asleep(first), "memory pressure overrides it");
        assert_eq!(
            counted(consent.as_ref(), "tabs_slept_under_memory_warning"),
            1
        );
        drop(started);
    }

    #[test]
    fn a_reopen_is_never_counted_without_the_sleep_it_pairs_with() {
        let started = crate::telemetry::test_client::start(true);
        let world = World::new(1);
        let tab = &world.hidden[0];
        let now = ardia_state::store::now_ms() + 16 * 60 * MINUTE_MS;
        world.seen(tab, now - 3 * 60 * MINUTE_MS);
        started
            .client
            .set_sharing(false, ardia_telemetry::SharingSource::Settings, None);
        let rules = SleepRules {
            tabs: 1,
            hidden_ms: 30 * MINUTE_MS,
            pressure: MemoryPressure::Normal,
            per_tick: 4,
            every_ms: MINUTE_MS,
        };
        let state = world.app.store().snapshot();
        let awake = world.app.awake_engine_tabs(&state);
        world.app.sweep(&state, &awake, &rules, now);
        assert!(world.asleep(tab), "slept while sharing is off");
        started
            .client
            .set_sharing(true, ardia_telemetry::SharingSource::Settings, None);
        let on = ardia_telemetry::consent_now();
        world.pump();
        world.activate(tab);
        let counts = taken(on.as_ref());
        assert_eq!(field(&counts, "tabs_slept_over_budget"), 0);
        assert_eq!(field(&counts, "tabs_slept_over_budget_reopened"), 0);
        assert!(
            world
                .app
                .bridge
                .lock()
                .lifecycle
                .reopened_soon
                .contains_key(tab),
            "the protection itself stays"
        );
        drop(started);
    }

    #[test]
    fn a_tab_memory_saver_slept_wakes_on_hover_and_is_put_back_after_two_minutes_unopened() {
        use crate::hover_wake::{HOVER_WAKE_KEPT_MS, HoverWake};
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(1);
        let tab = &world.hidden[0];
        let engine_tab = world.engine_tab(tab);
        world.engine.discard(engine_tab).expect("discard");
        world.pump();
        assert!(world.asleep(tab), "the engine's own sleep reached the app");
        taken(consent.as_ref());
        world.engine.take_calls();
        let now = ardia_state::store::now_ms();
        assert_eq!(
            world.app.wake_on_hover(tab, consent.clone(), now),
            Some(HoverWake::Discarded)
        );
        assert!(
            world
                .engine
                .take_calls()
                .contains(&ardia_engine::mock::MockCall::WakeIfSleeping(engine_tab))
        );
        assert!(!world.asleep(tab), "the row shows it waking");
        assert_eq!(
            world.app.wake_on_hover(tab, consent.clone(), now + 50),
            None,
            "a second hover keeps the first wake"
        );
        world.pump();
        let state = world.app.store().snapshot();
        assert_eq!(
            world
                .app
                .tend_hover_wakes(&state, now + HOVER_WAKE_KEPT_MS - 1),
            0
        );
        assert_eq!(
            world.app.tend_hover_wakes(&state, now + HOVER_WAKE_KEPT_MS),
            1
        );
        assert!(world.asleep(tab), "put back to sleep");
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "tabs_woken_on_hover"), 1);
        assert_eq!(field(&counts, "hover_wakes_put_back"), 1);
        assert_eq!(field(&counts, "hover_woken_tabs_opened"), 0);
        drop(started);
    }

    #[test]
    fn a_hover_wake_opened_within_ten_seconds_is_counted_once_and_never_put_back() {
        use crate::hover_wake::HOVER_WAKE_KEPT_MS;
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(1);
        let tab = &world.hidden[0];
        world
            .engine
            .discard(world.engine_tab(tab))
            .expect("discard");
        world.pump();
        taken(consent.as_ref());
        let now = ardia_state::store::now_ms();
        assert!(world.app.wake_on_hover(tab, consent.clone(), now).is_some());
        world.activate(tab);
        world.activate(&world.front);
        let state = world.app.store().snapshot();
        assert_eq!(
            world.app.tend_hover_wakes(&state, now + HOVER_WAKE_KEPT_MS),
            0
        );
        assert!(!world.asleep(tab));
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "tabs_woken_on_hover"), 1);
        assert_eq!(field(&counts, "hover_woken_tabs_opened"), 1);
        drop(started);
    }

    #[test]
    fn a_reopened_closed_tab_is_counted_once_its_page_arrives_and_whether_it_can_go_back() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let [with_back, without_back] = [&world.hidden[0], &world.hidden[1]];
        let histories = std::collections::HashMap::from([
            (
                with_back.to_string(),
                r#"["https://before.example/","https://hidden-0.example/"]"#,
            ),
            (without_back.to_string(), r#"["https://hidden-1.example/"]"#),
        ]);
        world
            .engine
            .set_service_handler("ac_tab_restore_take", move |_, args| {
                let key = args.get("key").and_then(Value::as_str).unwrap_or_default();
                Ok(serde_json::json!({ "state": histories.get(key).copied().unwrap_or("") }))
            });
        let window = world
            .app
            .store()
            .snapshot()
            .tab(with_back.as_str())
            .map(|tab| tab.window_id.clone())
            .expect("a window");
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "reopened_pages"), 0, "opened, not reopened");
        for tab in [with_back, without_back] {
            world.app.dispatch_quietly(Action::CloseTabs {
                tabs: vec![tab.clone()],
                last_closes_window: false,
            });
            world.pump();
        }
        for _ in 0..2 {
            world.app.dispatch_quietly(Action::ReopenClosed {
                window: Some(window.clone()),
            });
            world.pump();
            world.pump();
        }
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "reopened_pages"), 2);
        assert_eq!(field(&counts, "reopened_pages_with_back"), 1);
        let reopened: Vec<TabId> = world
            .app
            .bridge
            .lock()
            .lifecycle
            .reopening
            .keys()
            .cloned()
            .collect();
        assert!(
            reopened.is_empty(),
            "each reopened page counts once: {reopened:?}"
        );
        drop(started);
    }

    #[test]
    fn menu_sleeps_count_the_tabs_kept_awake_and_those_slept_past_automatic_protections() {
        use ardia_ui::UiHost;
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(3);
        let [past, kept, plain] = [&world.hidden[0], &world.hidden[1], &world.hidden[2]];
        world
            .engine
            .set_soft_keeps(world.engine_tab(past), vec![13]);
        world.engine.set_soft_keeps(world.engine_tab(kept), vec![2]);
        taken(consent.as_ref());
        world
            .app
            .sleep_tabs_from_menu(vec![past.clone(), kept.clone(), plain.clone()]);
        world.pump();
        assert!(world.asleep(past) && world.asleep(plain));
        assert!(!world.asleep(kept));
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "menu_sleeps_kept_awake"), 1);
        assert_eq!(field(&counts, "menu_sleeps_past_automatic"), 1);
        assert_eq!(
            counts.get("menu_sleep_kept_reason"),
            Some(&json!("other")),
            "a keep the menus can't override is reported by its kind"
        );
        world.app.dispatch_quietly(Action::SleepTabs {
            tabs: vec![kept.clone()],
        });
        world.pump();
        let counts = taken(consent.as_ref());
        assert_eq!(
            field(&counts, "menu_sleeps_kept_awake"),
            0,
            "a sleep asked outside the menus isn't a menu sleep"
        );
        assert_eq!(counts.get("menu_sleep_kept_reason"), None);
        drop(started);
    }

    #[test]
    fn a_menu_sleep_kept_awake_records_which_protection_kept_it() {
        use ardia_ui::UiHost;
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let [playing, capturing] = [&world.hidden[0], &world.hidden[1]];
        world
            .engine
            .set_soft_keeps(world.engine_tab(playing), vec![13, 5]);
        world
            .engine
            .set_soft_keeps(world.engine_tab(capturing), vec![16]);
        taken(consent.as_ref());
        world.app.sleep_tabs_from_menu(vec![playing.clone()]);
        world.pump();
        assert!(!world.asleep(playing), "audio keeps the tab awake");
        let counts = taken(consent.as_ref());
        assert_eq!(field(&counts, "menu_sleeps_kept_awake"), 1);
        assert_eq!(counts.get("menu_sleep_kept_reason"), Some(&json!("audio")));
        world.app.sleep_tabs_from_menu(vec![capturing.clone()]);
        world.pump();
        let counts = taken(consent.as_ref());
        assert_eq!(
            counts.get("menu_sleep_kept_reason"),
            Some(&json!("capturing"))
        );
        assert_eq!(
            taken(consent.as_ref()).get("menu_sleep_kept_reason"),
            None,
            "the reason goes out once"
        );
        drop(started);
    }

    #[test]
    fn kept_awake_reasons_skip_the_protections_asking_overrides() {
        assert_eq!(kept_awake_reason(&[13, 5]), "audio");
        assert_eq!(kept_awake_reason(&[-1]), "noPage");
        assert_eq!(kept_awake_reason(&[8]), "pictureInPicture");
        assert_eq!(kept_awake_reason(&[20]), "device");
        assert_eq!(kept_awake_reason(&[27]), "typedInput");
        assert_eq!(kept_awake_reason(&[24]), "devTools");
        assert_eq!(kept_awake_reason(&[100, 2]), "other");
        assert_eq!(kept_awake_reason(&[2]), "other");
        assert_eq!(kept_awake_reason(&[]), "other");
    }

    #[test]
    fn a_tab_slept_by_hand_or_under_pressure_never_wakes_on_hover() {
        let _started = crate::telemetry::test_client::start(true);
        let world = World::new(2);
        let [by_hand, automatic] = [&world.hidden[0], &world.hidden[1]];
        world.app.dispatch_quietly(Action::SleepTabs {
            tabs: vec![by_hand.clone()],
        });
        world.pump();
        assert!(world.asleep(by_hand));
        let now = ardia_state::store::now_ms();
        assert_eq!(world.app.wake_on_hover(by_hand, None, now), None);
        world
            .engine
            .discard(world.engine_tab(automatic))
            .expect("discard");
        world.pump();
        world.app.bridge.lock().lifecycle.system = Some(SystemState {
            memory_pressure: MemoryPressure::Warning,
            ..SystemState::default()
        });
        assert_eq!(world.app.wake_on_hover(automatic, None, now), None);
        world.app.bridge.lock().lifecycle.system = Some(SystemState::default());
        world.app.dispatch_quietly(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("memorySaver", false),
            from_sync: false,
        });
        assert_eq!(world.app.wake_on_hover(automatic, None, now), None);
        world.app.dispatch_quietly(Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("memorySaver", true),
            from_sync: false,
        });
        assert!(world.app.wake_on_hover(automatic, None, now).is_some());
    }

    #[test]
    fn a_hover_wake_still_busy_at_two_minutes_goes_back_to_sleep_once_it_is_free() {
        use crate::hover_wake::{HOVER_WAKE_KEPT_MS, HOVER_WAKE_PUT_BACK_FOR_MS};
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let [busy, stuck] = [&world.hidden[0], &world.hidden[1]];
        for tab in [busy, stuck] {
            world
                .engine
                .discard(world.engine_tab(tab))
                .expect("discard");
        }
        world.pump();
        taken(consent.as_ref());
        let now = ardia_state::store::now_ms();
        for tab in [busy, stuck] {
            assert!(world.app.wake_on_hover(tab, consent.clone(), now).is_some());
        }
        let loading = |tab: &TabId, on: bool| {
            world.app.dispatch_quietly(Action::UpdatePage {
                tab: tab.clone(),
                update: PageUpdate {
                    loading: Some(on),
                    ..PageUpdate::default()
                },
            });
        };
        loading(busy, true);
        loading(stuck, true);
        let tend = |at: Millis| {
            let state = world.app.store().snapshot();
            world.app.tend_hover_wakes(&state, at)
        };
        assert_eq!(tend(now + HOVER_WAKE_KEPT_MS), 0, "both are still loading");
        assert!(!world.asleep(busy) && !world.asleep(stuck));
        loading(busy, false);
        assert_eq!(
            tend(now + HOVER_WAKE_KEPT_MS + 5_000),
            1,
            "the put-back is tried again once the page is free"
        );
        assert!(world.asleep(busy));
        assert_eq!(tend(now + HOVER_WAKE_PUT_BACK_FOR_MS), 0);
        loading(stuck, false);
        assert_eq!(
            tend(now + HOVER_WAKE_PUT_BACK_FOR_MS + 5_000),
            0,
            "after ten minutes it's left awake"
        );
        assert!(!world.asleep(stuck));
        assert_eq!(counted(consent.as_ref(), "hover_wakes_put_back"), 1);
        drop(started);
    }

    #[test]
    fn a_pinned_tab_the_engine_slept_proactively_is_counted_by_the_old_apps_name() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(2);
        let [pinned, plain] = [&world.hidden[0], &world.hidden[1]];
        world.app.dispatch_quietly(Action::SetPin {
            tab: pinned.clone(),
            pin: Some(ardia_state::model::TabPin::Row),
        });
        world.pump();
        taken(consent.as_ref());
        for tab in [pinned, plain] {
            assert_eq!(
                world
                    .engine
                    .tab_action(world.engine_tab(tab), ardia_engine::TabAction::Discard),
                Ok(true)
            );
        }
        world.pump();
        assert!(world.asleep(pinned) && world.asleep(plain));
        assert_eq!(
            counted(consent.as_ref(), "pinned_tabs_slept_by_memory_saver"),
            1
        );
        drop(started);
    }

    #[test]
    fn a_capture_indicator_a_crashed_page_leaves_behind_is_cleared_and_counted() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(1);
        let tab = &world.hidden[0];
        let engine_tab = world.engine_tab(tab);
        world
            .engine
            .simulate_capture(engine_tab, true)
            .expect("capture");
        world.pump();
        assert!(world.app.bridge.lock().media_access.contains_key(tab));
        taken(consent.as_ref());
        world
            .engine
            .simulate_renderer_crash(engine_tab)
            .expect("crash");
        world.pump();
        assert!(!world.app.bridge.lock().media_access.contains_key(tab));
        assert_eq!(counted(consent.as_ref(), "capture_indicators_cleared"), 1);
        world
            .engine
            .simulate_renderer_crash(engine_tab)
            .expect("crash");
        world.pump();
        assert_eq!(
            counted(consent.as_ref(), "capture_indicators_cleared"),
            0,
            "nothing was left to clear"
        );
        drop(started);
    }

    #[test]
    fn a_media_card_a_crashed_page_leaves_behind_is_cleared_and_counted() {
        let started = crate::telemetry::test_client::start(true);
        let consent = ardia_telemetry::consent_now();
        let world = World::new(1);
        let tab = &world.hidden[0];
        let engine_tab = world.engine_tab(tab);
        world
            .engine
            .simulate_page_message(
                engine_tab,
                "nowPlaying",
                r#"{"title":"Song","playbackState":"playing"}"#,
                "",
                true,
            )
            .expect("now playing");
        world.pump();
        assert!(
            world
                .app
                .bridge
                .lock()
                .media
                .book
                .sessions
                .contains_key(tab)
        );
        taken(consent.as_ref());
        world
            .engine
            .simulate_renderer_crash(engine_tab)
            .expect("crash");
        world.pump();
        assert!(
            !world
                .app
                .bridge
                .lock()
                .media
                .book
                .sessions
                .contains_key(tab)
        );
        assert_eq!(counted(consent.as_ref(), "media_cards_cleared"), 1);
        world
            .engine
            .simulate_renderer_crash(engine_tab)
            .expect("crash");
        world.pump();
        assert_eq!(
            counted(consent.as_ref(), "media_cards_cleared"),
            0,
            "nothing was left to clear"
        );
        drop(started);
    }
}

#[cfg(test)]
mod pressure_field_tests {
    use super::*;

    #[test]
    fn a_rise_in_memory_pressure_is_counted_by_the_old_apps_names() {
        assert_eq!(
            pressure_field(MemoryPressure::Warning),
            Some("memory_pressure_warnings")
        );
        assert_eq!(
            pressure_field(MemoryPressure::Critical),
            Some("memory_pressure_criticals")
        );
        assert_eq!(pressure_field(MemoryPressure::Normal), None);
    }
}
