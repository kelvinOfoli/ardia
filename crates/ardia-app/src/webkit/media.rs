use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use ardia_state::TabId;
use ardia_ui::host_data::HostTopics;
use ardia_ui::media::session::MediaCommand;
use serde_json::Value;

use super::services::{self, PageMessage, js_string};
use crate::coordinator::AppCoordinator;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SightAction {
    None,
    Open,
    Close,
    HeldForFullScreen,
    CloseHeldForFullScreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reported {
    pub close_again: bool,
    pub held_now: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipReport {
    pub active: bool,
    pub unloaded: bool,
}

pub fn pip_report(data: &Value) -> Option<PipReport> {
    let active = data.get("active")?.as_bool()?;
    let unloaded = match data.get("unloaded") {
        None => false,
        Some(flag) => flag.as_bool()?,
    };
    Some(PipReport { active, unloaded })
}

pub fn full_screen_on(state: isize) -> bool {
    matches!(state, 1 | 2)
}

pub fn tab_in_sight(
    shown_in_window: Option<bool>,
    held_in_full_screen: Option<bool>,
    hosted: bool,
    window_seen: Option<bool>,
    view_seen: impl FnOnce() -> bool,
) -> Option<bool> {
    if let Some(full_screen_window_seen) = held_in_full_screen {
        return Some(full_screen_window_seen);
    }
    match shown_in_window {
        Some(false) => Some(false),
        Some(true) if hosted => window_seen,
        Some(true) => Some(window_seen.unwrap_or_else(view_seen)),
        None => Some(view_seen()),
    }
}

#[derive(Debug, Default)]
pub struct WindowSights {
    seen: HashMap<usize, bool>,
}

impl WindowSights {
    pub fn note(&mut self, window: usize, shows: bool) {
        self.seen.insert(window, shows);
    }

    pub fn forget(&mut self, window: usize) {
        self.seen.remove(&window);
    }

    pub fn seen(&self, window: usize) -> bool {
        self.seen.get(&window).copied().unwrap_or(true)
    }
}

pub const PICTURE_IN_PICTURE_FRAME_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoPip {
    seen: bool,
    auto_opened: bool,
    reported_active: bool,
    full_screen: bool,
    settling_from_full_screen: bool,
    seen_in_full_screen: bool,
    open_requests: u64,
    held_until_back: bool,
    close_asked: bool,
    held_while_away: bool,
    cancelled_request: Option<u64>,
    following_tab: Option<TabId>,
    picture_in_picture_frames: HashSet<String>,
}

impl Default for AutoPip {
    fn default() -> Self {
        AutoPip {
            seen: true,
            auto_opened: false,
            reported_active: false,
            full_screen: false,
            settling_from_full_screen: false,
            seen_in_full_screen: false,
            open_requests: 0,
            held_until_back: false,
            close_asked: false,
            held_while_away: false,
            cancelled_request: None,
            following_tab: None,
            picture_in_picture_frames: HashSet::new(),
        }
    }
}

impl AutoPip {
    pub fn opens_over_full_screen(&self) -> bool {
        self.full_screen && self.seen_in_full_screen
    }

    pub fn open_requests(&self) -> u64 {
        self.open_requests
    }

    pub fn held_until_back(&self) -> bool {
        self.held_until_back
    }

    pub fn reported_active(&self) -> bool {
        self.reported_active
    }

    pub fn picture_in_picture_frame_count(&self) -> usize {
        self.picture_in_picture_frames.len()
    }

    pub fn report(&mut self, data: &Value, frame: &str) -> Option<(bool, Reported)> {
        let report = pip_report(data)?;
        let active = self.picture_in_picture(frame, report.active)?;
        Some((active, self.reported(active, !report.unloaded)))
    }

    pub fn page_full_screen(&mut self, on: bool, tab: &TabId) {
        if self.following_tab.as_ref() != Some(tab) {
            self.following_tab = Some(tab.clone());
            self.settling_from_full_screen = false;
        } else if on == self.full_screen {
            return;
        } else {
            self.settling_from_full_screen =
                !on && (self.full_screen || self.settling_from_full_screen);
        }
        self.full_screen = on;
        self.seen_in_full_screen = false;
    }

    pub fn answered(&mut self, request: u64, opened: bool) {
        if request != self.open_requests || opened {
            return;
        }
        self.auto_opened = false;
        if self.cancelled_request == Some(request) {
            self.cancelled_request = None;
        }
    }

    pub fn sight(
        &mut self,
        now_seen: bool,
        user_in: bool,
        inline: bool,
        enabled: bool,
        playing: bool,
    ) -> SightAction {
        if self.held_until_back {
            if !(now_seen && user_in) {
                return SightAction::None;
            }
            self.held_until_back = false;
        }
        if now_seen && (inline || !self.settling_from_full_screen) {
            self.settling_from_full_screen = false;
            self.held_while_away = false;
            self.seen_in_full_screen = self.full_screen;
            if !self.full_screen {
                self.cancelled_request = None;
            }
        }
        let held = !now_seen
            && ((self.full_screen && !self.seen_in_full_screen) || self.settling_from_full_screen);
        let slipped = held && self.auto_opened;
        let action = self.follow(now_seen || held, enabled, playing);
        if !held || self.held_while_away {
            return action;
        }
        if action == SightAction::Close {
            self.held_while_away = true;
            if !slipped {
                self.close_asked = false;
                return SightAction::None;
            }
            self.cancelled_request = Some(self.open_requests);
            return SightAction::CloseHeldForFullScreen;
        }
        if action != SightAction::None || !enabled || !playing {
            return action;
        }
        self.held_while_away = true;
        SightAction::HeldForFullScreen
    }

    fn follow(&mut self, now_seen: bool, enabled: bool, playing: bool) -> SightAction {
        if now_seen == self.seen {
            return SightAction::None;
        }
        self.seen = now_seen;
        if !now_seen {
            if !enabled || !playing || self.reported_active {
                return SightAction::None;
            }
            self.auto_opened = true;
            self.open_requests += 1;
            return SightAction::Open;
        }
        if !self.auto_opened && !self.reported_active {
            return SightAction::None;
        }
        self.auto_opened = false;
        self.close_asked = true;
        SightAction::Close
    }

    pub fn note_requested_close(&mut self) {
        if self.reported_active {
            self.close_asked = true;
        }
    }

    pub fn requested_close_failed(&mut self) {
        self.close_asked = false;
    }

    pub fn picture_in_picture(&mut self, frame: &str, active: bool) -> Option<bool> {
        if active {
            if !self.picture_in_picture_frames.contains(frame)
                && self.picture_in_picture_frames.len() >= PICTURE_IN_PICTURE_FRAME_LIMIT
            {
                return None;
            }
            self.picture_in_picture_frames.insert(frame.to_owned());
            self.held_until_back = false;
            return Some(true);
        }
        if !self.picture_in_picture_frames.remove(frame)
            || !self.picture_in_picture_frames.is_empty()
        {
            return None;
        }
        Some(false)
    }

    pub fn reported(&mut self, active: bool, dismissed: bool) -> Reported {
        let mut result = Reported::default();
        if !active && self.reported_active {
            self.auto_opened = false;
            self.cancelled_request = None;
            if dismissed && !self.close_asked && !self.seen && !self.held_until_back {
                self.held_until_back = true;
                result.held_now = true;
            }
        }
        if active
            && self.cancelled_request == Some(self.open_requests)
            && (self.full_screen || self.settling_from_full_screen)
        {
            self.cancelled_request = None;
            result.close_again = true;
        }
        self.reported_active = active;
        self.close_asked = false;
        result
    }

    pub fn page_gone(&mut self) -> bool {
        let was_active = self.reported_active;
        self.picture_in_picture_frames.clear();
        self.reported_active = false;
        self.auto_opened = false;
        self.close_asked = false;
        was_active
    }
}

#[derive(Default)]
struct TabMedia {
    playing: HashSet<String>,
    rule: AutoPip,
    held_in_sight: bool,
    full_screen_state: isize,
    kept_shown_counted: bool,
}

#[derive(Default)]
struct Book {
    tabs: HashMap<TabId, TabMedia>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

fn with_book<R>(run: impl FnOnce(&mut Book) -> R) -> R {
    let mut slot = BOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    run(slot.get_or_insert_with(Book::default))
}

pub fn media_script(action: &str, seconds: f64) -> String {
    let seconds = if seconds.is_finite() { seconds } else { 0.0 };
    format!(
        "window.__ardia && window.__ardia.media({}, {seconds})",
        js_string(action)
    )
}

pub fn pip_script(on: bool, automatic: bool, over_full_screen: bool) -> String {
    format!(
        "window.__ardia ? window.__ardia.pictureInPicture({on}, {automatic}, {over_full_screen}) : false"
    )
}

#[cfg(target_os = "macos")]
mod sight {
    use std::cell::RefCell;
    use std::sync::Once;

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSArray, NSString};

    use ardia_state::TabId;

    pub fn seen(tab: &TabId) -> bool {
        let Some(web) = crate::webkit::page::web_of(tab) else {
            return false;
        };
        unsafe {
            let hidden: bool = msg_send![&*web, isHiddenOrHasHiddenAncestor];
            if hidden {
                return false;
            }
            let window: Option<Retained<AnyObject>> = msg_send![&*web, window];
            let Some(window) = window else {
                return false;
            };
            if std::env::var_os("ARDIA_BACKGROUND").is_some_and(|v| !v.is_empty() && v != "0") {
                return true;
            }
            let state: usize = msg_send![&*window, occlusionState];
            let miniaturized: bool = msg_send![&*window, isMiniaturized];
            state & (1 << 1) != 0 && !miniaturized
        }
    }

    pub fn full_screen_state(tab: &TabId) -> isize {
        let Some(web) = crate::webkit::page::web_of(tab) else {
            return 0;
        };
        unsafe {
            let answers: bool = msg_send![&*web, respondsToSelector: objc2::sel!(fullscreenState)];
            if !answers {
                return 0;
            }
            msg_send![&*web, fullscreenState]
        }
    }

    pub fn held_in_full_screen(tab: &TabId, state: isize) -> Option<bool> {
        if state == 0 {
            return None;
        }
        let web = crate::webkit::page::web_of(tab)?;
        unsafe {
            let superview: Option<Retained<AnyObject>> = msg_send![&*web, superview];
            let superview = superview?;
            let class = NSString::from_class(superview.class());
            if class.to_string() == "GPUINativeViewContainer" {
                return None;
            }
            let window: Option<Retained<AnyObject>> = msg_send![&*web, window];
            let Some(window) = window else {
                return Some(false);
            };
            let state: usize = msg_send![&*window, occlusionState];
            Some(state & (1 << 1) != 0)
        }
    }

    unsafe extern "C" {
        fn ardia_pip_user_in_another_app() -> bool;
    }

    pub fn user_in() -> bool {
        !unsafe { ardia_pip_user_in_another_app() }
    }

    thread_local! {
        static SIGHTS: RefCell<super::WindowSights> = RefCell::new(super::WindowSights::default());
        static CHANGED: RefCell<Option<std::rc::Rc<dyn Fn()>>> = const { RefCell::new(None) };
    }

    pub fn full_screen_changed() {
        let changed = CHANGED.with(|changed| changed.borrow().clone());
        if let Some(changed) = changed {
            changed();
        }
    }

    fn background() -> bool {
        std::env::var_os("ARDIA_BACKGROUND").is_some_and(|v| !v.is_empty() && v != "0")
    }

    unsafe fn shows(window: *mut AnyObject) -> bool {
        unsafe {
            let visible: bool = msg_send![window, isVisible];
            let miniaturized: bool = msg_send![window, isMiniaturized];
            if !visible || miniaturized {
                return false;
            }
            let state: usize = msg_send![window, occlusionState];
            let style: usize = msg_send![window, styleMask];
            state & (1 << 1) != 0 || style & (1 << 14) != 0
        }
    }

    fn note_window(window: *mut AnyObject) {
        if window.is_null() {
            return;
        }
        let shows = unsafe { shows(window) };
        SIGHTS.with(|sights| sights.borrow_mut().note(window as usize, shows));
    }

    fn note_every_window() {
        let Some(apps) = AnyClass::get(c"NSApplication") else {
            return;
        };
        unsafe {
            let app: *mut AnyObject = msg_send![apps, sharedApplication];
            if app.is_null() {
                return;
            }
            let windows: Option<Retained<NSArray<AnyObject>>> = msg_send![app, windows];
            for window in windows.iter().flat_map(|windows| windows.to_vec()) {
                note_window(Retained::as_ptr(&window).cast_mut());
            }
        }
    }

    pub fn window_seen(handle: ardia_engine::NativeWindowHandle) -> Option<bool> {
        if !crate::acted_full_screen::plausible_object(handle) {
            return None;
        }
        if background() {
            return Some(true);
        }
        let window = handle.0.cast::<AnyObject>();
        let miniaturized: bool = unsafe { msg_send![window, isMiniaturized] };
        if miniaturized {
            return Some(false);
        }
        Some(SIGHTS.with(|sights| sights.borrow().seen(window as usize)))
    }

    pub fn watch(changed: impl Fn() + 'static) {
        static ONCE: Once = Once::new();
        let changed: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(changed);
        CHANGED.with(|slot| {
            slot.borrow_mut().get_or_insert_with(|| changed.clone());
        });
        ONCE.call_once(|| {
            let Some(centers) = AnyClass::get(c"NSNotificationCenter") else {
                return;
            };
            unsafe {
                let center: Retained<AnyObject> = msg_send![centers, defaultCenter];
                for (name, scope) in [
                    ("NSWindowDidChangeOcclusionStateNotification", Scope::Window),
                    ("NSWindowDidMiniaturizeNotification", Scope::Window),
                    ("NSWindowDidDeminiaturizeNotification", Scope::Window),
                    ("NSWindowWillCloseNotification", Scope::Closing),
                    ("NSApplicationDidHideNotification", Scope::App),
                    ("NSApplicationDidUnhideNotification", Scope::App),
                    ("NSApplicationDidResignActiveNotification", Scope::App),
                    ("NSApplicationDidBecomeActiveNotification", Scope::App),
                ] {
                    let changed = changed.clone();
                    let block = RcBlock::new(move |note: *mut AnyObject| {
                        let object: *mut AnyObject = if note.is_null() {
                            std::ptr::null_mut()
                        } else {
                            msg_send![note, object]
                        };
                        match scope {
                            Scope::Window => note_window(object),
                            Scope::Closing => {
                                SIGHTS.with(|sights| sights.borrow_mut().forget(object as usize))
                            }
                            Scope::App => note_every_window(),
                        }
                        changed()
                    });
                    let observer: Option<Retained<AnyObject>> = msg_send![
                        &*center,
                        addObserverForName: &*NSString::from_str(name),
                        object: std::ptr::null::<AnyObject>(),
                        queue: std::ptr::null::<AnyObject>(),
                        usingBlock: &*block
                    ];
                    std::mem::forget(observer);
                }
            }
        });
    }

    #[derive(Clone, Copy)]
    enum Scope {
        Window,
        Closing,
        App,
    }
}

#[cfg(not(target_os = "macos"))]
mod sight {
    use ardia_state::TabId;

    pub fn seen(_: &TabId) -> bool {
        true
    }

    pub fn full_screen_state(_: &TabId) -> isize {
        0
    }

    pub fn held_in_full_screen(_: &TabId, _: isize) -> Option<bool> {
        None
    }

    pub fn user_in() -> bool {
        true
    }

    pub fn full_screen_changed() {}

    pub fn window_seen(_: ardia_engine::NativeWindowHandle) -> Option<bool> {
        None
    }

    pub fn watch(_: impl Fn() + 'static) {}
}

pub fn page_full_screen_changed() {
    sight::full_screen_changed();
}

pub fn page_gone(tab: &TabId) -> bool {
    with_book(|book| {
        book.tabs
            .get_mut(tab)
            .is_some_and(|media| media.rule.page_gone())
    })
}

fn answer_opened(answer: Option<&Value>) -> bool {
    answer.and_then(Value::as_bool) == Some(true)
}

impl AppCoordinator {
    pub(crate) fn webkit_media_message(&self, tab: &TabId, message: &PageMessage) {
        match message.kind.as_str() {
            "nowPlaying" => {
                let page = ardia_engine::PageMessage {
                    kind: message.kind.clone(),
                    json: message.data.to_string(),
                    frame_id: message.frame.clone(),
                    main_frame: message.main_frame,
                    origin: message.origin.clone(),
                };
                self.media_page_message(tab, &page);
            }
            "media" => {
                let playing = message.data.get("playing").and_then(Value::as_bool) == Some(true);
                with_book(|book| {
                    let media = book.tabs.entry(tab.clone()).or_default();
                    if playing {
                        media.playing.insert(message.frame.clone());
                    } else {
                        media.playing.remove(&message.frame);
                    }
                });
                self.webkit_watch_sight();
                self.webkit_update_sight(tab);
            }
            "pip" => {
                let (was_held, reported) = with_book(|book| {
                    let rule = &mut book.tabs.entry(tab.clone()).or_default().rule;
                    let was_held = rule.held_until_back();
                    let reported = rule.report(&message.data, &message.frame);
                    (was_held && !rule.held_until_back(), reported)
                });
                let Some((active, reported)) = reported else {
                    return;
                };
                if reported.close_again {
                    self.webkit_close_pip(tab, None);
                }
                if reported.held_now {
                    ardia_telemetry::counts::count("auto_pip_held_after_close");
                } else if was_held {
                    self.webkit_update_sight(tab);
                }
                let changed = self.bridge.lock().media.book.set_pip(tab, active);
                if changed {
                    self.signal.emit(HostTopics::PAGE);
                }
            }
            _ => {}
        }
    }

    fn webkit_selected_frame(&self, tab: &TabId) -> Option<String> {
        self.bridge
            .lock()
            .media
            .frames
            .get(tab)
            .map(|frames| frames.selected_frame().to_owned())
            .filter(|frame| !frame.is_empty())
    }

    pub(crate) fn webkit_media_command(&self, tab: &TabId, command: MediaCommand) -> bool {
        if !crate::webkit::page::has(tab) {
            return false;
        }
        let (action, seconds) = command.wire();
        let frame = self.webkit_selected_frame(tab);
        services::run(tab, frame.as_deref(), &media_script(action, seconds), None);
        true
    }

    pub(crate) fn webkit_set_pip(&self, tab: &TabId, on: bool, automatic: bool) -> bool {
        if !crate::webkit::page::has(tab) {
            return false;
        }
        if on {
            self.webkit_open_pip(tab, automatic, false);
            return true;
        }
        with_book(|book| {
            if let Some(media) = book.tabs.get_mut(tab) {
                media.rule.note_requested_close();
            }
        });
        let tab_again = tab.clone();
        self.webkit_close_pip(
            tab,
            Some(Box::new(move |answer| {
                if !answer_opened(answer.as_ref()) {
                    with_book(|book| {
                        if let Some(media) = book.tabs.get_mut(&tab_again) {
                            media.rule.requested_close_failed();
                        }
                    });
                }
            })),
        );
        true
    }

    fn webkit_open_pip(&self, tab: &TabId, automatic: bool, over_full_screen: bool) {
        let code = pip_script(true, automatic, over_full_screen);
        let frame = self.webkit_selected_frame(tab);
        let consent = ardia_telemetry::counts::consent_in_scope();
        let request = with_book(|book| {
            book.tabs
                .get(tab)
                .map(|media| media.rule.open_requests())
                .unwrap_or_default()
        });
        let tab_again = tab.clone();
        services::run(
            tab,
            frame.as_deref(),
            &code,
            Some(Box::new(move |answer| {
                if !automatic {
                    return;
                }
                let opened = answer_opened(answer.as_ref());
                with_book(|book| {
                    if let Some(media) = book.tabs.get_mut(&tab_again) {
                        media.rule.answered(request, opened);
                    }
                });
                if answer.as_ref().and_then(Value::as_str) == Some("nothingPlaying") {
                    ardia_telemetry::counts::add_for(
                        consent.as_ref(),
                        "auto_pip_nothing_playing",
                        1,
                    );
                }
            })),
        );
    }

    fn webkit_close_pip(&self, tab: &TabId, answered: Option<Box<dyn FnOnce(Option<Value>)>>) {
        let code = pip_script(false, false, false);
        let frames: Vec<String> = with_book(|book| {
            book.tabs
                .get(tab)
                .map(|media| media.playing.iter().cloned().collect())
                .unwrap_or_default()
        });
        for frame in frames {
            services::run(tab, Some(&frame), &code, None);
        }
        services::run(tab, None, &code, answered);
        if self.bridge.lock().media.book.set_pip(tab, false) {
            self.signal.emit(HostTopics::PAGE);
        }
    }

    fn webkit_watch_sight(&self) {
        let me = self.weak();
        sight::watch(move || {
            if let Some(c) = me.upgrade() {
                c.webkit_reconsider_sight();
            }
        });
    }

    pub(crate) fn webkit_reconsider_sight(&self) {
        let tabs: Vec<TabId> = with_book(|book| book.tabs.keys().cloned().collect());
        for tab in tabs {
            self.webkit_update_sight(&tab);
        }
    }

    fn webkit_update_sight(&self, tab: &TabId) {
        if !crate::webkit::page::has(tab) {
            return;
        }
        let state = self.store().snapshot();
        let enabled = state.settings.auto_picture_in_picture;
        let home = state
            .tab(tab.as_str())
            .and_then(|listed| state.window(listed.window_id.as_str()));
        let shown_in_window =
            home.map(|window| crate::reconcile::shown_tabs(&state, window).contains(tab));
        let window_seen = home
            .and_then(|window| self.engine_window(&window.id))
            .and_then(|engine_window| self.hosted_native_window(engine_window))
            .and_then(|native| sight::window_seen(native.handle()));
        let full_screen_state = sight::full_screen_state(tab);
        let held_in_full_screen = sight::held_in_full_screen(tab, full_screen_state);
        let view_seen = sight::seen(tab);
        let hosted = self.config.hosts_native_windows;
        let user_in = sight::user_in();
        let Some(seen) = tab_in_sight(
            shown_in_window,
            held_in_full_screen,
            hosted,
            window_seen,
            || view_seen,
        ) else {
            return;
        };
        let (action, held, kept_shown, over_full_screen) = with_book(|book| {
            let media = book.tabs.entry(tab.clone()).or_default();
            let playing = !media.playing.is_empty();
            if full_screen_state != media.full_screen_state {
                if full_screen_state == 1 {
                    media.kept_shown_counted = false;
                }
                media.full_screen_state = full_screen_state;
            }
            let kept_shown = shown_in_window == Some(false)
                && held_in_full_screen.is_some()
                && !std::mem::replace(&mut media.kept_shown_counted, true);
            media
                .rule
                .page_full_screen(full_screen_on(full_screen_state), tab);
            let holding = seen && held_in_full_screen.is_none() && !view_seen && enabled && playing;
            let held = holding && !std::mem::replace(&mut media.held_in_sight, holding);
            if !holding {
                media.held_in_sight = false;
            }
            let action = media.rule.sight(
                seen,
                user_in,
                held_in_full_screen.is_none(),
                enabled,
                playing,
            );
            (
                action,
                held,
                kept_shown,
                media.rule.opens_over_full_screen(),
            )
        });
        if held {
            ardia_telemetry::counts::count("webkit_auto_pip_held_in_sight");
        }
        if kept_shown {
            crate::webkit::telemetry::note_webkit_count("fullscreenKeptShown");
        }
        match action {
            SightAction::Open => self.webkit_open_pip(tab, true, over_full_screen),
            SightAction::Close => self.webkit_close_pip(tab, None),
            SightAction::HeldForFullScreen => {
                crate::webkit::telemetry::note_webkit_count("autoPictureInPictureFullscreenHold");
            }
            SightAction::CloseHeldForFullScreen => {
                self.webkit_close_pip(tab, None);
                crate::webkit::telemetry::note_webkit_count("autoPictureInPictureFullscreenHold");
            }
            SightAction::None => {}
        }
    }

    pub(crate) fn webkit_media_committed(&self, tab: &TabId) {
        with_book(|book| {
            if let Some(media) = book.tabs.get_mut(tab) {
                media.playing.clear();
            }
        });
        self.reset_page_media(tab);
    }

    pub(crate) fn webkit_media_closed(&self, tab: &TabId) {
        with_book(|book| book.tabs.remove(tab));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use SightAction::{CloseHeldForFullScreen, HeldForFullScreen, None as Nothing, Open};

    fn tab(n: u32) -> TabId {
        TabId::new(format!("tab-{n}"))
    }

    fn away(rule: &mut AutoPip, seen: bool, user_in: bool) -> SightAction {
        rule.sight(seen, user_in, true, true, true)
    }

    fn look(rule: &mut AutoPip, seen: bool, enabled: bool, playing: bool) -> SightAction {
        rule.sight(seen, true, true, enabled, playing)
    }

    fn inline(rule: &mut AutoPip, seen: bool, inline: bool) -> SightAction {
        rule.sight(seen, true, inline, true, true)
    }

    fn report(rule: &mut AutoPip, active: bool) -> Reported {
        rule.reported(active, true)
    }

    #[test]
    fn leaving_a_playing_tab_opens_once_and_returning_closes_once() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, true), Open);
        assert_eq!(away(&mut rule, false, true), Nothing);
        assert_eq!(away(&mut rule, true, true), SightAction::Close);
        assert_eq!(away(&mut rule, true, true), Nothing);
    }

    #[test]
    fn nothing_opens_with_the_setting_off_or_nothing_playing() {
        let mut off = AutoPip::default();
        assert_eq!(look(&mut off, false, false, true), Nothing);
        assert_eq!(look(&mut off, true, false, true), Nothing);
        let mut idle = AutoPip::default();
        assert_eq!(look(&mut idle, false, true, false), Nothing);
        assert_eq!(look(&mut idle, true, true, false), Nothing);
    }

    #[test]
    fn a_picture_in_picture_the_person_closed_doesnt_reopen_while_away() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        assert!(report(&mut rule, false).held_now);
        assert_eq!(away(&mut rule, false, false), Nothing);
        assert_eq!(away(&mut rule, true, true), Nothing);
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn a_glimpse_of_the_window_after_the_person_closed_it_while_away_doesnt_reopen_it() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        assert!(report(&mut rule, false).held_now);
        assert!(rule.held_until_back());
        for _ in 0..3 {
            assert_eq!(away(&mut rule, true, false), Nothing);
            assert_eq!(away(&mut rule, false, false), Nothing);
        }
        assert_eq!(away(&mut rule, true, true), Nothing);
        assert!(!rule.held_until_back());
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn one_the_app_closed_on_a_glimpse_still_reopens_when_the_window_is_covered_again() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        assert_eq!(away(&mut rule, true, false), SightAction::Close);
        assert!(!report(&mut rule, false).held_now);
        assert!(!rule.held_until_back());
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn one_the_person_closed_while_on_the_tab_holds_nothing() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, true, true), Nothing);
        report(&mut rule, true);
        assert!(!report(&mut rule, false).held_now);
        assert!(!rule.held_until_back());
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn one_that_ends_while_the_window_shows_holds_nothing_even_with_another_app_in_front() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        assert_eq!(away(&mut rule, true, false), SightAction::Close);
        report(&mut rule, true);
        assert!(!report(&mut rule, false).held_now);
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn coming_back_still_ends_one_the_page_opened_again_while_held() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        assert!(report(&mut rule, false).held_now);
        report(&mut rule, true);
        assert_eq!(away(&mut rule, true, false), Nothing);
        assert_eq!(away(&mut rule, true, true), SightAction::Close);
    }

    #[test]
    fn returning_ends_one_the_page_reports_open_even_with_the_setting_off() {
        let mut rule = AutoPip::default();
        report(&mut rule, true);
        assert_eq!(rule.sight(false, false, true, false, true), Nothing);
        assert_eq!(
            rule.sight(true, true, true, false, true),
            SightAction::Close
        );
    }

    #[test]
    fn leave_and_return_before_the_page_reports_still_pair_up() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        assert_eq!(away(&mut rule, true, true), SightAction::Close);
        report(&mut rule, false);
        assert_eq!(away(&mut rule, false, false), Open);
    }

    #[test]
    fn picture_in_picture_handed_from_one_frame_to_another_stays_open_and_never_holds_the_tab() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        assert_eq!(rule.picture_in_picture("old", true), Some(true));
        report(&mut rule, true);
        assert_eq!(rule.picture_in_picture("new", true), Some(true));
        report(&mut rule, true);
        assert_eq!(rule.picture_in_picture("old", false), None);
        assert!(!rule.held_until_back());
        assert!(rule.reported_active());
        assert_eq!(rule.picture_in_picture("new", false), Some(false));
        assert!(report(&mut rule, false).held_now);
    }

    #[test]
    fn a_close_from_a_frame_that_never_popped_out_is_ignored() {
        let mut rule = AutoPip::default();
        assert_eq!(rule.picture_in_picture("stray", false), None);
        assert_eq!(rule.picture_in_picture("frame", true), Some(true));
        assert_eq!(rule.picture_in_picture("frame", true), Some(true));
        assert_eq!(rule.picture_in_picture("frame", false), Some(false));
        assert_eq!(rule.picture_in_picture("frame", false), None);
    }

    #[test]
    fn a_hand_off_where_the_old_frame_closes_first_leaves_the_tab_free_once_the_new_frame_opens() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        assert_eq!(rule.picture_in_picture("old", true), Some(true));
        report(&mut rule, true);
        assert_eq!(rule.picture_in_picture("old", false), Some(false));
        report(&mut rule, false);
        assert!(rule.held_until_back());
        assert_eq!(rule.picture_in_picture("new", true), Some(true));
        assert!(!rule.held_until_back());
        report(&mut rule, true);
        assert!(rule.reported_active());
    }

    #[test]
    fn a_frame_unloading_with_its_video_popped_out_while_away_doesnt_hold_the_tab() {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        assert_eq!(rule.picture_in_picture("frame", true), Some(true));
        report(&mut rule, true);
        assert_eq!(rule.picture_in_picture("frame", false), Some(false));
        assert!(!rule.reported(false, false).held_now);
        assert!(!rule.held_until_back());
        assert!(!rule.reported_active());
    }

    #[test]
    fn a_dead_content_process_forgets_its_frames_so_the_reloaded_pages_own_close_counts_and_holds_nothing()
     {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        assert_eq!(rule.picture_in_picture("dead", true), Some(true));
        report(&mut rule, true);
        assert!(rule.page_gone());
        assert!(!rule.held_until_back());
        assert!(!rule.reported_active());
        assert_eq!(rule.picture_in_picture_frame_count(), 0);
        assert_eq!(rule.picture_in_picture("fresh", true), Some(true));
        assert_eq!(rule.picture_in_picture("fresh", false), Some(false));
        assert!(!rule.page_gone());
    }

    #[test]
    fn no_more_than_a_handful_of_frames_are_kept() {
        let mut rule = AutoPip::default();
        for index in 0..PICTURE_IN_PICTURE_FRAME_LIMIT {
            assert_eq!(
                rule.picture_in_picture(&format!("frame{index}"), true),
                Some(true)
            );
        }
        assert_eq!(rule.picture_in_picture("one too many", true), None);
        assert_eq!(rule.picture_in_picture("frame0", true), Some(true));
        assert_eq!(
            rule.picture_in_picture_frame_count(),
            PICTURE_IN_PICTURE_FRAME_LIMIT
        );
    }

    #[test]
    fn a_page_entering_its_own_full_screen_keeps_its_video_instead_of_popping_it_out() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        rule.page_full_screen(false, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert_eq!(look(&mut rule, false, true, true), Open);
    }

    #[test]
    fn leaving_a_full_screen_pages_space_once_it_has_been_seen_there_opens_automatic_picture_in_picture()
     {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert!(rule.seen_in_full_screen);
        assert_eq!(look(&mut rule, false, true, true), Open);
        assert_eq!(look(&mut rule, true, true, true), SightAction::Close);
    }

    #[test]
    fn a_new_full_screen_holds_again_until_its_own_window_is_seen() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        rule.page_full_screen(false, &tab(1));
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        rule.page_full_screen(true, &tab(1));
        assert!(!rule.seen_in_full_screen);
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
    }

    #[test]
    fn a_late_pop_out_reported_after_the_full_screen_window_comes_into_sight_is_still_closed() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert!(report(&mut rule, true).close_again);
    }

    #[test]
    fn a_pop_out_that_slipped_ahead_of_full_screen_closes_once_the_page_reports_it() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.answered(rule.open_requests(), true);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert_eq!(look(&mut rule, false, true, false), Nothing);
    }

    #[test]
    fn a_picture_in_picture_the_person_opened_before_full_screen_is_left_open_and_not_counted_as_a_held_pop_out()
     {
        let mut rule = AutoPip::default();
        report(&mut rule, true);
        assert_eq!(look(&mut rule, false, false, true), Nothing);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, false, true), Nothing);
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert!(rule.reported_active());
    }

    #[test]
    fn full_screen_starting_with_automatic_picture_in_picture_off_never_closes_a_manual_one() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, false, true), Nothing);
        report(&mut rule, true);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, false, true), Nothing);
        assert!(!rule.close_asked);
    }

    #[test]
    fn the_hold_lasts_until_the_window_is_seen_again_after_full_screen_ends() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        rule.page_full_screen(false, &tab(1));
        assert!(rule.settling_from_full_screen);
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
        rule.page_full_screen(true, &tab(1));
        rule.page_full_screen(false, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert!(!rule.settling_from_full_screen);
    }

    #[test]
    fn a_full_screen_hold_counts_only_when_the_pop_out_would_have_happened() {
        let mut off = AutoPip::default();
        off.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut off, false, false, true), Nothing);
        let mut idle = AutoPip::default();
        idle.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut idle, false, true, false), Nothing);
        assert_eq!(look(&mut idle, false, true, true), HeldForFullScreen);
    }

    #[test]
    fn a_tab_that_was_never_in_full_screen_pops_out_as_before() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(false, &tab(1));
        assert!(!rule.settling_from_full_screen);
        assert_eq!(look(&mut rule, false, true, true), Open);
    }

    #[test]
    fn an_automatic_open_the_page_answered_as_not_opened_is_neither_closed_nor_counted_when_full_screen_follows()
     {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.answered(rule.open_requests(), false);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, false), Nothing);
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
    }

    #[test]
    fn an_answer_to_an_older_automatic_open_leaves_the_newer_one_alone() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        let older = rule.open_requests();
        assert_eq!(look(&mut rule, true, true, true), SightAction::Close);
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.answered(older, false);
        assert!(rule.auto_opened);
        assert_eq!(look(&mut rule, true, true, true), SightAction::Close);
    }

    #[test]
    fn a_view_adopted_after_its_full_screen_ended_while_parked_starts_without_the_hold() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        rule.page_full_screen(false, &tab(1));
        assert!(rule.settling_from_full_screen);
        rule.page_full_screen(false, &tab(2));
        assert!(!rule.settling_from_full_screen);
        assert_eq!(look(&mut rule, false, true, true), Open);
    }

    #[test]
    fn a_view_adopted_while_still_in_full_screen_keeps_the_hold() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        rule.page_full_screen(true, &tab(2));
        assert!(rule.full_screen);
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
        rule.page_full_screen(false, &tab(2));
        assert!(rule.settling_from_full_screen);
    }

    #[test]
    fn a_pop_out_the_page_reports_open_after_full_screen_cancelled_it_is_closed_again_once() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        rule.answered(rule.open_requests(), true);
        assert!(report(&mut rule, true).close_again);
        assert!(!report(&mut rule, true).close_again);
    }

    #[test]
    fn a_picture_in_picture_the_person_opens_in_full_screen_after_the_cancelled_one_ended_stays_open()
     {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.answered(rule.open_requests(), true);
        assert!(!report(&mut rule, true).close_again);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        assert!(!report(&mut rule, false).close_again);
        assert!(!report(&mut rule, true).close_again);
    }

    #[test]
    fn a_cancelled_pop_out_the_page_never_opened_doesnt_close_a_later_one() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        rule.answered(rule.open_requests(), false);
        assert!(!report(&mut rule, true).close_again);
    }

    #[test]
    fn a_late_report_after_the_person_is_back_or_once_full_screen_is_over_and_seen_is_left_alone() {
        let mut rule = AutoPip::default();
        assert_eq!(look(&mut rule, false, true, true), Open);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), CloseHeldForFullScreen);
        rule.page_full_screen(false, &tab(1));
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert!(!report(&mut rule, true).close_again);
    }

    #[test]
    fn leaving_the_space_of_a_full_screen_the_page_was_seen_in_opens_over_it() {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert!(!rule.opens_over_full_screen());
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert_eq!(look(&mut rule, false, true, true), Open);
        assert!(rule.opens_over_full_screen());
    }

    #[test]
    fn a_sight_change_while_webkit_is_leaving_full_screen_holds_even_after_the_full_screen_was_seen()
     {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        rule.page_full_screen(false, &tab(1));
        assert!(!rule.seen_in_full_screen);
        assert!(!rule.opens_over_full_screen());
        assert_eq!(look(&mut rule, false, true, true), HeldForFullScreen);
        rule.page_full_screen(false, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert_eq!(look(&mut rule, true, true, true), Nothing);
        assert_eq!(look(&mut rule, false, true, true), Open);
    }

    #[test]
    fn the_exit_hold_outlasts_the_departing_full_screen_window_and_ends_only_when_the_inline_tab_is_seen()
     {
        let mut rule = AutoPip::default();
        rule.page_full_screen(true, &tab(1));
        assert_eq!(inline(&mut rule, true, false), Nothing);
        rule.page_full_screen(false, &tab(1));
        assert_eq!(inline(&mut rule, true, false), Nothing);
        assert!(rule.settling_from_full_screen);
        assert_eq!(inline(&mut rule, false, true), HeldForFullScreen);
        assert_eq!(inline(&mut rule, true, true), Nothing);
        assert!(!rule.settling_from_full_screen);
        assert_eq!(inline(&mut rule, false, true), Open);
    }

    #[test]
    fn a_picture_in_picture_the_person_already_has_open_is_never_taken_for_an_automatic_one() {
        let mut rule = AutoPip::default();
        report(&mut rule, true);
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert!(!rule.auto_opened);
        rule.page_full_screen(true, &tab(1));
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert_eq!(look(&mut rule, false, true, true), Nothing);
        assert!(rule.reported_active());
    }

    #[test]
    fn a_close_the_tab_asked_for_while_unseen_never_holds_the_tab_and_a_failed_or_idle_request_doesnt_linger()
     {
        let mut rule = AutoPip::default();
        assert_eq!(away(&mut rule, false, false), Open);
        report(&mut rule, true);
        rule.note_requested_close();
        assert!(rule.close_asked);
        assert!(!report(&mut rule, false).held_now);
        assert!(!rule.held_until_back());
        rule.note_requested_close();
        assert!(!rule.close_asked);
        report(&mut rule, true);
        rule.note_requested_close();
        rule.requested_close_failed();
        assert!(!rule.close_asked);
        assert!(report(&mut rule, false).held_now);
    }

    #[test]
    fn a_pip_report_takes_only_real_booleans_and_rejects_anything_else_whole() {
        let mut rule = AutoPip::default();
        assert_eq!(
            pip_report(&serde_json::json!({"active": true})),
            Some(PipReport {
                active: true,
                unloaded: false
            })
        );
        assert_eq!(
            pip_report(&serde_json::json!({"active": false, "unloaded": true})),
            Some(PipReport {
                active: false,
                unloaded: true
            })
        );
        for hostile in [
            serde_json::json!({"active": 1}),
            serde_json::json!({"active": "true"}),
            serde_json::json!({"active": true, "unloaded": 1}),
            serde_json::json!({"active": true, "unloaded": null}),
            serde_json::json!(null),
            serde_json::json!([true]),
        ] {
            assert_eq!(pip_report(&hostile), None, "{hostile}");
            assert_eq!(rule.report(&hostile, "frame"), None, "{hostile}");
        }
        assert_eq!(rule.picture_in_picture_frame_count(), 0);
        assert_eq!(
            rule.report(&serde_json::json!({"active": true}), "frame"),
            Some((true, Reported::default()))
        );
    }

    #[test]
    fn only_entering_and_in_full_screen_count_as_on_so_leaving_starts_the_exit_hold() {
        assert!(!full_screen_on(0));
        assert!(full_screen_on(1));
        assert!(full_screen_on(2));
        assert!(!full_screen_on(3));
    }

    #[test]
    fn a_page_held_in_full_screen_is_seen_while_its_full_screen_window_is_whatever_the_tab_shows() {
        assert_eq!(
            tab_in_sight(Some(false), Some(true), true, Some(true), || false),
            Some(true)
        );
        assert_eq!(
            tab_in_sight(Some(true), Some(false), true, Some(true), || true),
            Some(false)
        );
        assert_eq!(
            tab_in_sight(None, Some(true), true, None, || false),
            Some(true)
        );
        assert_eq!(
            tab_in_sight(Some(false), None, true, Some(true), || true),
            Some(false)
        );
        assert_eq!(
            tab_in_sight(Some(true), None, true, Some(true), || false),
            Some(true)
        );
    }

    #[test]
    fn leaving_full_screen_in_a_moved_window_keeps_the_tab_in_sight() {
        let mut rule = AutoPip::default();
        let view_left_behind = || false;
        let exiting = tab_in_sight(Some(true), Some(true), true, Some(false), view_left_behind);
        assert_eq!(exiting, Some(true));
        assert_eq!(look(&mut rule, true, true, true), SightAction::None);
        let put_back = tab_in_sight(Some(true), None, true, Some(true), view_left_behind);
        assert_eq!(put_back, Some(true));
        assert_eq!(look(&mut rule, true, true, true), SightAction::None);
        let switched_away = tab_in_sight(Some(false), None, true, Some(true), || true);
        assert_eq!(switched_away, Some(false));
        assert_eq!(look(&mut rule, false, true, true), SightAction::Open);
        assert_eq!(
            tab_in_sight(Some(true), None, true, Some(false), || true),
            Some(false)
        );
        assert_eq!(tab_in_sight(None, None, true, None, || true), Some(true));
        assert_eq!(
            tab_in_sight(Some(true), None, false, None, || false),
            Some(false)
        );
    }

    #[test]
    fn moving_a_playing_tab_to_a_new_window_never_opens_picture_in_picture() {
        let mut rule = AutoPip::default();
        let mut sights = WindowSights::default();
        let new_window = 0x7000;
        let mid_move = tab_in_sight(Some(true), None, true, None, || false);
        assert_eq!(
            mid_move, None,
            "while the new window has no native window yet there's nothing to decide"
        );
        let first_look = tab_in_sight(
            Some(true),
            None,
            true,
            Some(sights.seen(new_window)),
            || false,
        );
        assert_eq!(
            first_look,
            Some(true),
            "a window counts as seen until macOS says it's covered"
        );
        assert_eq!(look(&mut rule, true, true, true), SightAction::None);
        sights.note(new_window, false);
        assert!(!sights.seen(new_window));
        assert_eq!(look(&mut rule, false, true, true), SightAction::Open);
        sights.note(new_window, true);
        assert_eq!(
            look(&mut rule, sights.seen(new_window), true, true),
            SightAction::Close
        );
        sights.forget(new_window);
        assert!(sights.seen(new_window));
    }

    const PAGE_SCRIPT_HARNESS: &str = r#"
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
const source = readFileSync(process.argv[1], "utf8");
class VideoElement {}
function pageWithVideos(videos, shown = {}, parent = null) {
  const noop = () => {};
  const listeners = {};
  const posted = [];
  const document = { readyState: "complete", addEventListener: (name, run) => (listeners[name] = run), removeEventListener: noop, querySelectorAll: (s) => (s === "video" ? videos.slice() : []), dispatchEvent: () => true, pictureInPictureElement: null, body: null, documentElement: {}, ...shown };
  const windowListeners = {};
  const window = { document, addEventListener: (name, run) => (windowListeners[name] ??= []).push(run), location: { protocol: "https:", hostname: "example.test", origin: "https://example.test" }, navigator: {}, performance: { now: () => 0 }, setTimeout: noop, requestAnimationFrame: noop, EventTarget: class { addEventListener() {} }, HTMLVideoElement: VideoElement, webkit: { messageHandlers: { ardia: { postMessage: (m) => posted.push(m) } } } };
  window.window = window;
  window.parent = parent ?? window;
  window.top = parent ? (parent.top ?? parent) : window;
  runInNewContext(source, window);
  const pips = () => posted.filter((m) => m.kind === "pip").map((m) => m.data);
  return { ardia: window.__ardia, listeners, windowListeners, pips };
}
function video(name, { paused }) {
  const v = Object.assign(new VideoElement(), { name, paused, ended: false, clientWidth: 640, clientHeight: 360, webkitPresentationMode: "inline", entered: false });
  v.webkitSupportsPresentationMode = (mode) => mode === "picture-in-picture";
  v.webkitSetPresentationMode = (mode) => { v.webkitPresentationMode = mode; v.entered = mode === "picture-in-picture"; };
  return v;
}
const out = {};
for (const key of ["fullscreenElement", "webkitFullscreenElement"]) {
  const held = video("held", { paused: false });
  out[`auto_${key}`] = pageWithVideos([held], { [key]: held }).ardia.pictureInPicture(true, true);
  out[`auto_${key}_left_inline`] = !held.entered;
  const asked = video("asked", { paused: false });
  out[`manual_${key}`] = pageWithVideos([asked], { [key]: asked }).ardia.pictureInPicture(true);
}
const top = { document: { fullscreenElement: {}, querySelectorAll: () => [] } };
top.parent = top; top.top = top;
out.framed_under_full_screen = pageWithVideos([video("framed", { paused: false })], {}, top).ardia.pictureInPicture(true, true);
const sealed = {};
Object.defineProperty(sealed, "document", { get() { throw new Error("cross-origin"); } });
sealed.parent = sealed; sealed.top = sealed;
out.sealed_parent = pageWithVideos([video("free", { paused: false })], {}, sealed).ardia.pictureInPicture(true, true);
const native = Object.assign(video("native", { paused: true }), { webkitPresentationMode: "fullscreen" });
out.native_full_screen = pageWithVideos([video("playing", { paused: false }), native]).ardia.pictureInPicture(true, true);
const left = video("left", { paused: false });
out.over_full_screen = pageWithVideos([left], { fullscreenElement: left }).ardia.pictureInPicture(true, true, true);
out.not_full_screen = pageWithVideos([video("plain", { paused: false })]).ardia.pictureInPicture(true, true);
const first = video("first", { paused: false });
const second = video("second", { paused: false });
const page = pageWithVideos([first, second]);
page.listeners.enterpictureinpicture({ target: first, isTrusted: true });
page.listeners.enterpictureinpicture({ target: first, isTrusted: true });
page.listeners.leavepictureinpicture({ target: second, isTrusted: true });
page.listeners.enterpictureinpicture({ target: second, isTrusted: true });
page.listeners.leavepictureinpicture({ target: first, isTrusted: true });
for (const run of page.windowListeners.pagehide) run({ isTrusted: true });
for (const run of page.windowListeners.pagehide) run({ isTrusted: true });
out.reports = page.pips();
const forged = pageWithVideos([first, second]);
forged.listeners.enterpictureinpicture({ target: first, isTrusted: false });
forged.listeners.enterpictureinpicture({ target: second, isTrusted: true });
forged.listeners.leavepictureinpicture({ target: second, isTrusted: false });
for (const run of forged.windowListeners.pagehide) run({ isTrusted: false });
out.forged = forged.pips();
const shown = video("shown", { paused: false });
const presented = pageWithVideos([shown]);
shown.webkitPresentationMode = "picture-in-picture";
presented.listeners.webkitpresentationmodechanged({ target: shown, isTrusted: false });
out.presented_forged_enter = presented.pips();
presented.listeners.webkitpresentationmodechanged({ target: shown, isTrusted: true });
shown.webkitPresentationMode = "inline";
presented.listeners.webkitpresentationmodechanged({ target: shown, isTrusted: false });
out.presented = presented.pips();
process.stdout.write(JSON.stringify(out));
"#;

    #[test]
    fn the_page_refuses_an_automatic_picture_in_picture_while_shown_full_screen_and_reports_each_video_once()
     {
        let dir = std::env::temp_dir().join(format!("ardia-pip-page-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let script = dir.join("world.js");
        std::fs::write(&script, crate::webkit::services::WORLD_SCRIPT).expect("script");
        let output = std::process::Command::new("node")
            .args(["--input-type=module", "-e", PAGE_SCRIPT_HARNESS])
            .arg(&script)
            .output()
            .expect("node runs the page script");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let out: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(
            out,
            serde_json::json!({
                "auto_fullscreenElement": false,
                "auto_fullscreenElement_left_inline": true,
                "manual_fullscreenElement": true,
                "auto_webkitFullscreenElement": false,
                "auto_webkitFullscreenElement_left_inline": true,
                "manual_webkitFullscreenElement": true,
                "framed_under_full_screen": false,
                "sealed_parent": true,
                "native_full_screen": false,
                "over_full_screen": true,
                "not_full_screen": true,
                "reports": [
                    {"active": true},
                    {"active": true},
                    {"active": false, "unloaded": true}
                ],
                "forged": [
                    {"active": true}
                ],
                "presented_forged_enter": [],
                "presented": [
                    {"active": true}
                ]
            })
        );
    }

    #[test]
    fn scripts_call_the_page_bridge() {
        assert_eq!(
            media_script("seek", 3.5),
            "window.__ardia && window.__ardia.media(\"seek\", 3.5)"
        );
        assert!(media_script("play", f64::NAN).ends_with(", 0)"));
        assert_eq!(
            pip_script(true, false, false),
            "window.__ardia ? window.__ardia.pictureInPicture(true, false, false) : false"
        );
        assert_eq!(
            pip_script(true, true, true),
            "window.__ardia ? window.__ardia.pictureInPicture(true, true, true) : false"
        );
    }
}
