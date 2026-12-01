use std::collections::{HashMap, HashSet};
use std::sync::Weak;
use std::time::{Duration, Instant};

use ardia_engine::{Adoption, EngineProfileId, EngineTabId, EngineWindowId, Rect, WindowCommand};
use ardia_state::TabId;
use ardia_state::actions::Action;
use serde_json::{Value, json};

use super::table::{Done, Run, SocketMethod};
use super::targets::{STOPPED, Serving, timer};
use crate::control_methods::eligible_tab;
use crate::coordinator::AppCoordinator;
use crate::ipc::ControlError;

pub const CLOSE_AFTER: Duration = Duration::from_secs(5);
pub const CONFIRM_AFTER: Duration = Duration::from_millis(500);
pub const SWEEPS: u32 = 12;
pub const RECHECK_WAIT: Duration = Duration::from_secs(5);
const ADOPT_TRIES: u32 = 50;
const ADOPT_RETRY: Duration = Duration::from_millis(20);
const WINDOW_WIDTH: f64 = 1280.0;
const WINDOW_HEIGHT: f64 = 800.0;

const NO_SUCH_TAB: &str = "There's no such tab the ardia command can use.";
const SHOWN: &str = "That tab is shown in a window, so it can't go off-screen.";
const WAS_SHOWN: &str = "That tab has been shown in a window, so it can't go off-screen.";
const NOT_OPENED: &str = "The ardia command didn't open that tab.";
const NO_PAGE: &str = "That tab has no page loaded.";
const COULDNT: &str = "Ardia couldn't take that tab off-screen.";
const CLOSED_IT: &str = "Ardia couldn't take that tab off-screen, and closed it.";

#[derive(Default)]
pub struct Offscreen {
    windows: HashMap<EngineProfileId, EngineWindowId>,
    reserved: HashMap<EngineWindowId, u32>,
    served: bool,
    epoch: u64,
    schedules: u64,
    scheduled: Option<u64>,
}

impl Offscreen {
    fn owns(&self, epoch: u64, schedule: u64) -> bool {
        self.scheduled == Some(schedule) && self.epoch == epoch
    }

    fn release(&mut self, schedule: u64) {
        if self.scheduled == Some(schedule) {
            self.scheduled = None;
        }
    }
}

#[derive(Default)]
pub struct ControlIdle {
    connections: u64,
    idle_since: Option<Instant>,
}

impl ControlIdle {
    pub fn note(&mut self, payload: &Value) {
        let connections = connections_in(payload);
        if connections > 0 {
            self.idle_since = None;
        } else if self.connections > 0 || self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
        self.connections = connections;
    }

    pub fn idle_for(&self) -> Option<Duration> {
        if self.connections > 0 {
            return None;
        }
        Some(
            self.idle_since
                .map_or(Duration::MAX, |since| since.elapsed()),
        )
    }
}

fn connections_in(payload: &Value) -> u64 {
    if payload.get("state").and_then(Value::as_str) != Some("on") {
        return 0;
    }
    payload
        .get("connections")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn with_book<R>(c: &AppCoordinator, run: impl FnOnce(&mut Offscreen) -> R) -> R {
    run(&mut c.bridge.lock().offscreen)
}

fn refused(message: &str) -> ControlError {
    ControlError::new("refused", message)
}

fn shown(c: &AppCoordinator, tab: &TabId) -> bool {
    let state = c.store().snapshot();
    let active = state.tab(tab.as_str()).is_some_and(|t| {
        state
            .active_tab(t.window_id.as_str())
            .is_some_and(|front| front.id == *tab)
    });
    let in_split = state.split_of(tab.as_str()).is_some_and(|split| {
        state
            .tab(tab.as_str())
            .and_then(|t| state.active_tab(t.window_id.as_str()))
            .is_some_and(|front| {
                state
                    .split_of(front.id.as_str())
                    .is_some_and(|other| other.id == split.id)
            })
    });
    let hosted = c
        .bridge
        .lock()
        .shown
        .values()
        .any(|tabs| tabs.contains(tab));
    active || in_split || hosted
}

struct Reservation {
    coordinator: Weak<AppCoordinator>,
    profile: EngineProfileId,
    window: EngineWindowId,
}

impl Reservation {
    fn hold(c: &AppCoordinator, profile: EngineProfileId, window: EngineWindowId) -> Self {
        with_book(c, |book| *book.reserved.entry(window).or_default() += 1);
        Self {
            coordinator: c.weak(),
            profile,
            window,
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let Some(c) = self.coordinator.upgrade() else {
            return;
        };
        with_book(&c, |book| {
            if let Some(held) = book.reserved.get_mut(&self.window) {
                *held = held.saturating_sub(1);
                if *held == 0 {
                    book.reserved.remove(&self.window);
                }
            }
        });
        if let Some(engine) = c.engine() {
            release_if_idle(&c, &engine, self.profile, self.window);
        }
    }
}

fn offscreen_window(
    c: &AppCoordinator,
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
    profile: EngineProfileId,
) -> Option<Reservation> {
    let known = with_book(c, |book| book.windows.get(&profile).copied());
    if let Some(window) = known
        && engine.window_info(window).is_ok()
    {
        return Some(Reservation::hold(c, profile, window));
    }
    let window = engine
        .create_window(Rect::new(0.0, 0.0, WINDOW_WIDTH, WINDOW_HEIGHT))
        .ok()?;
    let marked = engine
        .window_command(window, WindowCommand::SetInternal { on: true })
        .and_then(|()| engine.window_command(window, WindowCommand::SetAutomation { on: true }));
    if marked.is_err() {
        let _ = engine.close_window(window);
        return None;
    }
    with_book(c, |book| book.windows.insert(profile, window));
    Some(Reservation::hold(c, profile, window))
}

fn host_page(
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
    window: EngineWindowId,
    tab: EngineTabId,
) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use objc2_foundation::NSRect;
        let (Ok(page), Ok(host)) = (
            engine.native_view_handle(tab),
            engine.window_host_view(window),
        ) else {
            return;
        };
        let page = page.handle().as_ptr().cast::<AnyObject>();
        let host = host.handle().as_ptr().cast::<AnyObject>();
        if page.is_null() || host.is_null() {
            return;
        }
        unsafe {
            let _: () = msg_send![page, removeFromSuperview];
            let bounds: NSRect = msg_send![host, bounds];
            let _: () = msg_send![page, setFrame: bounds];
            let _: () = msg_send![page, setAutoresizingMask: 18usize];
            let _: () = msg_send![page, setHidden: false];
            let _: () = msg_send![host, addSubview: page];
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (engine, window, tab);
}

async fn adoption(
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
    window: EngineWindowId,
    tab: EngineTabId,
) -> Adoption {
    for _ in 0..ADOPT_TRIES {
        match engine.can_adopt_tab(window, tab) {
            Ok(Adoption::Busy) => {
                let _ = timer(ADOPT_RETRY).await;
            }
            Ok(found) => return found,
            Err(_) => return Adoption::Refused,
        }
    }
    Adoption::Busy
}

fn take_off_screen(
    c: &AppCoordinator,
    tab: &TabId,
    engine_tab: EngineTabId,
    window: EngineWindowId,
) -> Result<Value, ControlError> {
    let Some(engine) = c.engine() else {
        return Err(refused(NO_PAGE));
    };
    if shown(c, tab) {
        return Err(refused(SHOWN));
    }
    match engine.adopt_tab(window, engine_tab) {
        Ok(Adoption::Adopted) => {}
        _ if engine.window_info(window).is_err() => return Err(refused(COULDNT)),
        _ => {
            let _ = engine.close(engine_tab);
            return Err(refused(CLOSED_IT));
        }
    }
    c.unbind_tab(tab);
    if c.config.hosts_native_windows {
        host_page(&engine, window, engine_tab);
    }
    c.dispatch_action(Action::ForgetTabs {
        tabs: vec![tab.clone()],
    })
    .map_err(|problem| ControlError::new("failed", problem.to_string()))?;
    count("cli_offscreen_tabs");
    Ok(json!({ "ok": true }))
}

fn count(field: &'static str) {
    add(field, 1);
}

fn offscreen(c: &AppCoordinator, connection: u64, params: Value, done: Done) {
    let state = c.store().snapshot();
    let Some(tab) = params
        .get("tab")
        .and_then(Value::as_str)
        .filter(|tab| eligible_tab(&state, tab))
        .map(TabId::new)
    else {
        return done(Err(ControlError::new("no_window", NO_SUCH_TAB)));
    };
    if shown(c, &tab) {
        return done(Err(refused(SHOWN)));
    }
    let serving = Serving::new(c, connection, "offscreen");
    let (Some(engine), Some(engine_tab)) = (c.engine(), c.engine_tab(&tab)) else {
        return done(Err(refused(NO_PAGE)));
    };
    let info = match engine.tab_info(engine_tab) {
        Ok(info) if !info.closed && !info.discarded => info,
        _ => return done(Err(refused(NO_PAGE))),
    };
    let profile_dir = state
        .tab(tab.as_str())
        .map(|t| state.engine_profile(&t.profile_id))
        .unwrap_or_default();
    let owns = engine.call_service(
        "ac_cli_owns_tab",
        &profile_dir,
        &json!({ "tab": info.tab_id }).to_string(),
    );
    let weak = c.weak();
    c.spawn(async move {
        let owner = match owns.await {
            Ok(owner) => owner,
            Err(problem) => return done(Err(ControlError::new("failed", problem.to_string()))),
        };
        if owner.get("owned") != Some(&Value::Bool(true)) {
            return done(Err(refused(NOT_OPENED)));
        }
        if owner.get("shown") == Some(&Value::Bool(true)) {
            return done(Err(refused(WAS_SHOWN)));
        }
        let Some(coordinator) = weak.upgrade() else {
            return done(Err(ControlError::new("failed", STOPPED)));
        };
        if shown(&coordinator, &tab) {
            return done(Err(refused(SHOWN)));
        }
        if !serving.serving() {
            return done(Err(ControlError::new("failed", STOPPED)));
        }
        let Some(profile) = info.profile else {
            return done(Err(refused(NO_PAGE)));
        };
        let Some(reservation) = offscreen_window(&coordinator, &engine, profile) else {
            return done(Err(refused(COULDNT)));
        };
        let window = reservation.window;
        drop(coordinator);
        let found = adoption(&engine, window, engine_tab).await;
        let Some(coordinator) = weak.upgrade() else {
            return done(Err(ControlError::new("failed", STOPPED)));
        };
        if found != Adoption::Adopted {
            return done(Err(refused(COULDNT)));
        }
        let recheck = engine.call_service(
            "ac_cli_owns_tab",
            &profile_dir,
            &json!({ "tab": info.tab_id }).to_string(),
        );
        drop(coordinator);
        let recheck =
            match futures::future::select(Box::pin(recheck), Box::pin(timer(RECHECK_WAIT))).await {
                futures::future::Either::Left((answer, _)) => answer,
                futures::future::Either::Right(_) => return done(Err(refused(COULDNT))),
            };
        match recheck {
            Ok(owner) if owner.get("owned") != Some(&Value::Bool(true)) => {
                return done(Err(refused(NOT_OPENED)));
            }
            Ok(owner) if owner.get("shown") == Some(&Value::Bool(true)) => {
                return done(Err(refused(WAS_SHOWN)));
            }
            Ok(_) => {}
            Err(problem) => return done(Err(ControlError::new("failed", problem.to_string()))),
        }
        let Some(coordinator) = weak.upgrade() else {
            return done(Err(ControlError::new("failed", STOPPED)));
        };
        if !serving.serving() {
            return done(Err(ControlError::new("failed", STOPPED)));
        }
        if coordinator.engine_tab(&tab) != Some(engine_tab)
            || !eligible_tab(&coordinator.store().snapshot(), tab.as_str())
        {
            return done(Err(ControlError::new("no_window", NO_SUCH_TAB)));
        }
        done(take_off_screen(&coordinator, &tab, engine_tab, window));
        drop(reservation);
    });
}

pub fn note_connections(c: &AppCoordinator, payload: &Value) {
    if connections_in(payload) > 0 {
        with_book(c, |book| {
            book.served = true;
            book.epoch += 1;
            book.scheduled = None;
        });
        return;
    }
    let armed = with_book(c, |book| {
        if !book.served || book.scheduled.is_some() {
            return None;
        }
        book.schedules += 1;
        book.scheduled = Some(book.schedules);
        Some((book.epoch, book.schedules))
    });
    let Some((epoch, schedule)) = armed else {
        return;
    };
    let weak = c.weak();
    c.spawn(async move {
        let mut wait = CLOSE_AFTER;
        let mut sweeps = 0;
        let mut pending: HashSet<EngineTabId> = HashSet::new();
        loop {
            let _ = timer(wait).await;
            let Some(coordinator) = weak.upgrade() else {
                return;
            };
            if !with_book(&coordinator, |book| book.owns(epoch, schedule)) {
                return;
            }
            let Some(engine) = coordinator.engine() else {
                return;
            };
            let status = engine.call_service("ac_cli_control", "", "{}");
            drop(coordinator);
            let live = status
                .await
                .ok()
                .and_then(|s| s.get("connections").and_then(Value::as_u64))
                .unwrap_or(0);
            let Some(coordinator) = weak.upgrade() else {
                return;
            };
            if !with_book(&coordinator, |book| book.owns(epoch, schedule)) {
                return;
            }
            let idle = coordinator.feed.control_idle_for();
            match idle {
                Some(idle) if live == 0 && idle < CLOSE_AFTER => {
                    wait = CLOSE_AFTER - idle;
                    continue;
                }
                Some(_) if live == 0 => {}
                _ => {
                    with_book(&coordinator, |book| book.release(schedule));
                    return;
                }
            }
            let asked = close_offscreen_tabs(&coordinator, &engine);
            pending.extend(asked.tabs.iter().copied());
            drop(coordinator);
            let _ = timer(CONFIRM_AFTER).await;
            let Some(coordinator) = weak.upgrade() else {
                return;
            };
            if !with_book(&coordinator, |book| book.owns(epoch, schedule)) {
                return;
            }
            let gone: Vec<EngineTabId> = pending
                .iter()
                .filter(|tab| match engine.tab_info(**tab) {
                    Ok(info) => info.closed,
                    Err(problem) => problem.is_gone(),
                })
                .copied()
                .collect();
            for tab in &gone {
                pending.remove(tab);
            }
            add("cli_offscreen_tabs_closed", gone.len() as u64);
            release_idle_windows(&coordinator, &engine);
            if coordinator.feed.control_idle_for().is_none() {
                with_book(&coordinator, |book| book.release(schedule));
                return;
            }
            let left = offscreen_tabs(&coordinator, &engine, false);
            let busy = with_book(&coordinator, |book| {
                !book.reserved.is_empty() || !book.windows.is_empty()
            });
            if pending.is_empty() && left.complete && left.tabs.is_empty() && !busy {
                with_book(&coordinator, |book| {
                    book.release(schedule);
                    book.served = false;
                });
                return;
            }
            sweeps += 1;
            if sweeps >= SWEEPS {
                with_book(&coordinator, |book| book.release(schedule));
                pending.extend(left.tabs);
                add("cli_offscreen_tabs_left_open", pending.len() as u64);
                return;
            }
            wait = CLOSE_AFTER;
        }
    });
}

pub struct Listed {
    pub tabs: Vec<EngineTabId>,
    pub complete: bool,
}

pub fn offscreen_tabs(
    c: &AppCoordinator,
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
    skip_reserved: bool,
) -> Listed {
    let windows: Vec<(EngineProfileId, EngineWindowId)> = with_book(c, |book| {
        book.windows
            .iter()
            .filter(|(_, window)| !skip_reserved || !book.reserved.contains_key(*window))
            .map(|(p, w)| (*p, *w))
            .collect()
    });
    let mut listed = Listed {
        tabs: Vec::new(),
        complete: true,
    };
    for (profile, window) in windows {
        match engine.tabs_for_profile(window, profile) {
            Ok(tabs) => listed.tabs.extend(tabs),
            Err(problem) if problem.is_gone() => forget_window(c, profile, window),
            Err(_) => listed.complete = false,
        }
    }
    listed
}

fn forget_window(c: &AppCoordinator, profile: EngineProfileId, window: EngineWindowId) {
    with_book(c, |book| {
        if book.windows.get(&profile) == Some(&window) {
            book.windows.remove(&profile);
        }
    });
}

fn release_if_idle(
    c: &AppCoordinator,
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
    profile: EngineProfileId,
    window: EngineWindowId,
) -> bool {
    if with_book(c, |book| book.reserved.contains_key(&window)) {
        return false;
    }
    let empty = match engine.tabs_for_profile(window, profile) {
        Ok(tabs) => tabs.is_empty(),
        Err(_) if engine.window_info(window).is_err() => {
            forget_window(c, profile, window);
            return true;
        }
        Err(problem) => profile_gone(&problem),
    };
    if !empty {
        return false;
    }
    let _ = engine.close_window(window);
    if engine.window_info(window).is_ok() {
        return false;
    }
    forget_window(c, profile, window);
    add("cli_offscreen_windows_released", 1);
    true
}

fn profile_gone(problem: &ardia_engine::EngineError) -> bool {
    matches!(
        problem,
        ardia_engine::EngineError::UnknownProfile(_) | ardia_engine::EngineError::BadArgument(_)
    )
}

fn release_idle_windows(
    c: &AppCoordinator,
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
) {
    let windows: Vec<(EngineProfileId, EngineWindowId)> = with_book(c, |book| {
        book.windows.iter().map(|(p, w)| (*p, *w)).collect()
    });
    for (profile, window) in windows {
        release_if_idle(c, engine, profile, window);
    }
}

pub fn holds_profile(c: &AppCoordinator, profile: EngineProfileId) -> bool {
    let Some(window) = with_book(c, |book| book.windows.get(&profile).copied()) else {
        return false;
    };
    if with_book(c, |book| book.reserved.contains_key(&window)) {
        return true;
    }
    c.engine().is_some_and(|engine| {
        engine
            .tabs_for_profile(window, profile)
            .is_ok_and(|tabs| !tabs.is_empty())
    })
}

pub fn release_profile_window(c: &AppCoordinator, profile: EngineProfileId) -> bool {
    let Some(window) = with_book(c, |book| book.windows.get(&profile).copied()) else {
        return true;
    };
    c.engine()
        .is_some_and(|engine| release_if_idle(c, &engine, profile, window))
}

#[cfg(test)]
pub(crate) fn reserve_for_tests(
    c: &AppCoordinator,
    profile: EngineProfileId,
    window: EngineWindowId,
) -> impl Drop {
    Reservation::hold(c, profile, window)
}

#[cfg(test)]
pub(crate) fn remember_window(
    c: &AppCoordinator,
    profile: EngineProfileId,
    window: EngineWindowId,
) {
    with_book(c, |book| book.windows.insert(profile, window));
}

fn add(field: &'static str, by: u64) {
    let consent = ardia_telemetry::counts::consent_in_scope();
    ardia_telemetry::counts::add_for(consent.as_ref(), field, by);
}

pub fn close_offscreen_tabs(
    c: &AppCoordinator,
    engine: &std::sync::Arc<dyn ardia_engine::BrowserEngine>,
) -> Listed {
    let listed = offscreen_tabs(c, engine, true);
    for tab in &listed.tabs {
        let _ = engine.close(*tab);
    }
    listed
}

pub const METHODS: &[SocketMethod] = &[SocketMethod {
    name: "offscreen",
    mutates: true,
    description: "Move a tab the command opened off-screen",
    params: || json!({ "type": "object", "properties": { "tab": { "type": "string" } }, "required": ["tab"], "additionalProperties": false }),
    result: "{ok}",
    run: Run::Later(offscreen),
    wait: Some(Duration::from_secs(10)),
}];
