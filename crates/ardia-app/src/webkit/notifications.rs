use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use ardia_engine::{PermissionRequest, PermissionResult};
use ardia_state::windows::WindowKind;
use ardia_state::{Action, TabId};
use serde_json::{Value, json};

use super::services::{self, PageMessage, js_string, url_origin};
use super::site_answers::{self, NOTIFICATIONS};
use crate::coordinator::{AppCoordinator, ShellEffect};
use crate::notifications::{NotificationResponse, Notifier, RichNotification};

pub const REQUEST_PREFIX: &str = "wk-notify-";
pub const SHOWN_PER_SCOPE: usize = 50;
pub const POSTED_KEPT: usize = 400;
pub const ICON_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_ICON_DATA_URI: usize = 1_049_600;

#[derive(Clone, Debug)]
struct Asked {
    tab: TabId,
    page_ids: Vec<String>,
    origin: String,
    profile: String,
}

pub const WAITERS_PER_PROMPT: usize = 64;

#[derive(Debug, PartialEq, Eq)]
enum Asking {
    New(String),
    Joined,
    Full,
    Gone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShownEntry {
    pub wire: String,
    pub profile: String,
    pub tag: String,
    pub scope: String,
    pub origin: String,
    pub entry: Value,
}

#[derive(Clone, Debug, PartialEq)]
struct Posted {
    engine: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkerNote {
    pub profile: String,
    pub origin: String,
    pub title: String,
    pub body: String,
    pub tag: String,
    pub silent: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebNote {
    pub wire: String,
    pub title: String,
    pub body: String,
    pub icon: Option<String>,
    pub tag: String,
    pub silent: bool,
    pub origin: String,
}

#[derive(Default)]
struct Book {
    asked: HashMap<String, Asked>,
    shown: HashMap<String, Vec<ShownEntry>>,
    posted: HashMap<String, Posted>,
    sequence: u64,
    next_request: u64,
    documents: HashMap<TabId, u64>,
}

impl Book {
    fn document(&self, tab: &TabId) -> u64 {
        self.documents.get(tab).copied().unwrap_or(0)
    }

    fn ask_in(
        &mut self,
        document: u64,
        tab: &TabId,
        page_id: &str,
        origin: &str,
        profile: &str,
    ) -> Asking {
        if self.document(tab) != document {
            return Asking::Gone;
        }
        self.ask(tab, page_id, origin, profile)
    }

    fn ask(&mut self, tab: &TabId, page_id: &str, origin: &str, profile: &str) -> Asking {
        if let Some(waiting) = self
            .asked
            .values_mut()
            .find(|a| a.tab == *tab && a.origin == origin && a.profile == profile)
        {
            if waiting.page_ids.len() >= WAITERS_PER_PROMPT {
                return Asking::Full;
            }
            waiting.page_ids.push(page_id.to_owned());
            return Asking::Joined;
        }
        self.next_request += 1;
        let request_id = format!("{REQUEST_PREFIX}{}", self.next_request);
        self.asked.insert(
            request_id.clone(),
            Asked {
                tab: tab.clone(),
                page_ids: vec![page_id.to_owned()],
                origin: origin.to_owned(),
                profile: profile.to_owned(),
            },
        );
        Asking::New(request_id)
    }
}

pub fn forget_asks(tab: &TabId) -> Vec<String> {
    with_book(|book| {
        *book.documents.entry(tab.clone()).or_insert(0) += 1;
        let gone: Vec<String> = book
            .asked
            .iter()
            .filter(|(_, asked)| asked.tab == *tab)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &gone {
            book.asked.remove(id);
        }
        gone
    })
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);
static NOTIFIER: OnceLock<Arc<dyn Notifier>> = OnceLock::new();
static COORDINATOR: Mutex<Option<Weak<AppCoordinator>>> = Mutex::new(None);
static LAUNCH: OnceLock<String> = OnceLock::new();

fn with_book<R>(run: impl FnOnce(&mut Book) -> R) -> R {
    let mut slot = BOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    run(slot.get_or_insert_with(Book::default))
}

fn notifier() -> &'static Arc<dyn Notifier> {
    NOTIFIER.get_or_init(crate::notifications::system)
}

pub(crate) fn coordinator() -> Option<Arc<AppCoordinator>> {
    COORDINATOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(Weak::upgrade)
}

fn launch() -> &'static str {
    LAUNCH.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let seed = format!("{nanos}-{}", std::process::id());
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(seed.as_bytes());
        digest[..4].iter().map(|b| format!("{b:02x}")).collect()
    })
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

pub fn mac_id(profile: &str, origin: &str, tag: &str, wire: &str) -> String {
    if tag.is_empty() {
        format!("web:{wire}")
    } else {
        format!("web:{}|{origin}#{tag}", hex(profile))
    }
}

pub fn page_wire_id(tab: &TabId, id: &str) -> String {
    format!("wk-n{}-t{}-{id}", launch(), hex(tab.as_str()))
}

pub fn live_page(wire: &str) -> Option<(TabId, String)> {
    let rest = wire.strip_prefix(&format!("wk-n{}-t", launch()))?;
    let (tab, id) = rest.split_once('-')?;
    Some((TabId::from(unhex(tab)?.as_str()), id.to_owned()))
}

fn next_wire() -> String {
    let next = with_book(|book| {
        book.sequence += 1;
        book.sequence
    });
    format!("wk-n{}-{next}", launch())
}

pub fn reply_script(detail: &Value) -> String {
    format!(
        "document.dispatchEvent(new CustomEvent(\"ardia:notification-reply\", {{ detail: {} }}))",
        js_string(&detail.to_string())
    )
}

fn text(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub fn scope_of(data: &Value, origin: &str) -> Option<String> {
    let raw = data.get("scope")?.as_str()?;
    let url = url::Url::parse(raw).ok()?;
    (url_origin(url.as_str()).as_deref() == Some(origin)).then(|| url.to_string())
}

fn shown_key(profile: &str, scope: &str) -> String {
    let store = if profile.contains('@') {
        format!("private@{}", profile.split('@').next().unwrap_or_default())
    } else {
        profile.to_owned()
    };
    format!("{store}|{scope}")
}

pub fn remember_shown(entry: ShownEntry) -> Option<String> {
    with_book(|book| {
        let key = shown_key(&entry.profile, &entry.scope);
        let mut replaced = None;
        if !entry.tag.is_empty()
            && let Some(old) = book
                .shown
                .get(&key)
                .and_then(|list| list.iter().find(|e| e.tag == entry.tag))
                .map(|e| e.wire.clone())
        {
            forget_in(book, &old);
            replaced = Some(old);
        }
        let list = book.shown.entry(key).or_default();
        list.retain(|e| e.wire != entry.wire);
        list.push(entry);
        if list.len() > SHOWN_PER_SCOPE {
            let extra = list.len() - SHOWN_PER_SCOPE;
            list.drain(..extra);
        }
        replaced
    })
}

fn forget_in(book: &mut Book, wire: &str) -> Option<ShownEntry> {
    let mut found = None;
    book.shown.retain(|_, list| {
        if let Some(at) = list.iter().position(|e| e.wire == wire) {
            found = Some(list.remove(at));
        }
        !list.is_empty()
    });
    found
}

pub fn forget_shown(wire: &str) -> Option<ShownEntry> {
    with_book(|book| forget_in(book, wire))
}

pub fn shows(wire: &str, profile: &str, origin: &str) -> bool {
    let site = format!("{}/", shown_key(profile, origin));
    with_book(|book| {
        book.shown
            .iter()
            .any(|(key, list)| key.starts_with(&site) && list.iter().any(|e| e.wire == wire))
    })
}

pub fn listed(profile: &str, scope: &str, tag: &str) -> Vec<Value> {
    with_book(|book| {
        book.shown
            .get(&shown_key(profile, scope))
            .map(|list| {
                list.iter()
                    .filter(|e| tag.is_empty() || e.tag == tag)
                    .map(|e| {
                        let mut entry = e.entry.clone();
                        if let Some(map) = entry.as_object_mut() {
                            map.insert("id".into(), Value::String(e.wire.clone()));
                        }
                        entry
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn note_posted(mac: &str, engine: &str) {
    with_book(|book| {
        if book.posted.len() >= POSTED_KEPT {
            book.posted.clear();
        }
        book.posted.insert(
            mac.to_owned(),
            Posted {
                engine: engine.to_owned(),
            },
        );
    });
}

fn posted_engine(mac: &str) -> Option<String> {
    with_book(|book| book.posted.get(mac).map(|p| p.engine.clone()))
}

pub fn count(name: &str) {
    super::telemetry::note_webkit_count(name);
}

pub fn prime(profile: &str) {
    if let Some(c) = coordinator() {
        let profile = profile.to_owned();
        c.post(move |c| c.prime_webkit_answers(&profile));
    }
}

pub fn site_label(origin: &str) -> String {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?.to_owned();
            Some(match u.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| origin.to_owned())
}

fn icon_bytes(icon: &str) -> Option<(Vec<u8>, &'static str)> {
    if let Some(rest) = icon.strip_prefix("data:image/") {
        if icon.len() > MAX_ICON_DATA_URI {
            return None;
        }
        let (header, payload) = rest.split_once(',')?;
        let subtype = header.split(';').next().unwrap_or_default();
        let bytes = if header.to_ascii_lowercase().ends_with(";base64") {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(payload.trim())
                .ok()?
        } else {
            percent_decode(payload)
        };
        return Some((
            bytes,
            super::notification_hub::icon_extension(&format!("image/{subtype}"), ""),
        ));
    }
    None
}

pub const ICON_SIDE: u32 = 64;
pub const MAX_FETCHED_ICON_BYTES: usize = 2 * 1024 * 1024;

pub fn is_remote_icon(icon: &str) -> bool {
    icon.starts_with("https://") || icon.starts_with("http://")
}

pub fn icon_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let source = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = source.dimensions();
    let longest = width.max(height);
    if longest == 0 {
        return None;
    }
    let side = ICON_SIDE.min(longest);
    let scale = side as f64 / longest as f64;
    let fitted_width = ((width as f64 * scale).round() as u32).clamp(1, side);
    let fitted_height = ((height as f64 * scale).round() as u32).clamp(1, side);
    let fitted = image::imageops::resize(
        &source,
        fitted_width,
        fitted_height,
        image::imageops::FilterType::CatmullRom,
    );
    let mut square = image::RgbaImage::new(side, side);
    image::imageops::overlay(
        &mut square,
        &fitted,
        i64::from((side - fitted_width) / 2),
        i64::from((side - fitted_height) / 2),
    );
    let mut png = std::io::Cursor::new(Vec::new());
    square.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

pub fn write_icon_file(id: &str, png: &[u8]) -> Option<PathBuf> {
    if png.is_empty() {
        return None;
    }
    use sha2::Digest as _;
    let named: String = sha2::Sha256::digest(id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let file = std::env::temp_dir().join(format!("ac-notification-{named}.png"));
    std::fs::write(&file, png).ok()?;
    Some(file)
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(value) = text
                .get(at + 1..at + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(value);
            at += 3;
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

pub fn icon_file(id: &str, icon: &str) -> Option<PathBuf> {
    let (bytes, _) = icon_bytes(icon)?;
    if bytes.is_empty() || bytes.len() > super::notification_hub::MAX_ICON_BYTES {
        return None;
    }
    write_icon_file(id, &icon_png(&bytes)?)
}

pub const WEB_NOTIFICATION_FAILED_EVENT: &str = "web_notification_failed";
const KNOWN_ERROR_DOMAINS: [&str; 4] = [
    "UNErrorDomain",
    "NSCocoaErrorDomain",
    "NSPOSIXErrorDomain",
    "NSOSStatusErrorDomain",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentWeb {
    pub title_length: usize,
    pub body_length: usize,
    pub icon_requested: bool,
    pub icon_failure: Option<&'static str>,
}

pub fn fetched_icon_failure(bytes: Option<&[u8]>) -> Option<&'static str> {
    match bytes {
        None => Some("download_failed"),
        Some([]) => Some("empty"),
        Some(bytes) if bytes.len() > MAX_FETCHED_ICON_BYTES => Some("too_large"),
        Some(_) => None,
    }
}

pub fn local_icon_failure(icon: &str) -> Option<&'static str> {
    match icon_bytes(icon) {
        None => Some("invalid_url"),
        Some((bytes, _)) if bytes.is_empty() => Some("empty"),
        Some((bytes, _)) if bytes.len() > super::notification_hub::MAX_ICON_BYTES => {
            Some("too_large")
        }
        Some(_) => None,
    }
}

pub fn web_failure_properties(
    sent: &SentWeb,
    icon_sent: bool,
    report: &crate::notifications::PostReport,
) -> serde_json::Map<String, serde_json::Value> {
    use crate::notifications::IconPosted;
    use serde_json::json;
    let icon_status = match &report.icon {
        IconPosted::Attached => "attached",
        IconPosted::Rejected(_) => "attachment_rejected",
        IconPosted::None if sent.icon_requested => sent.icon_failure.unwrap_or("download_failed"),
        IconPosted::None => "none",
    };
    let mut props = serde_json::Map::new();
    props.insert("title_length".into(), json!(sent.title_length));
    props.insert("body_length".into(), json!(sent.body_length));
    props.insert("icon_requested".into(), json!(sent.icon_requested));
    props.insert("icon_sent".into(), json!(icon_sent));
    props.insert("icon_status".into(), json!(icon_status));
    props.insert("via_shim".into(), json!(true));
    props.insert("threw".into(), json!(false));
    if let Some(code) = report.error_code {
        props.insert("error_code".into(), json!(code));
    }
    if let Some(domain) = &report.error_domain {
        let known = KNOWN_ERROR_DOMAINS
            .iter()
            .find(|known| *known == domain)
            .copied()
            .unwrap_or("other");
        props.insert("error_domain".into(), json!(known));
    }
    if let IconPosted::Rejected(Some(code)) = report.icon {
        props.insert("icon_error_code".into(), json!(code));
    }
    props
}

fn post_web(rich: &RichNotification, sent: SentWeb, consent: crate::counted::Token) {
    let icon_sent = rich.icon.is_some();
    notifier().post_rich_reporting(
        rich,
        Box::new(move |report| {
            if report.failed {
                ardia_telemetry::capture_for(
                    WEB_NOTIFICATION_FAILED_EVENT,
                    web_failure_properties(&sent, icon_sent, &report),
                    consent.as_ref(),
                );
            }
        }),
    );
}

pub fn fetched_icon_file(id: &str, bytes: Option<Vec<u8>>) -> Option<PathBuf> {
    let bytes = bytes.filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_FETCHED_ICON_BYTES)?;
    write_icon_file(id, &icon_png(&bytes)?)
}

pub fn worker_notification(
    note: WorkerNote,
    register: impl FnOnce(&WorkerNote, &str) -> Option<String> + 'static,
) {
    let Some(c) = coordinator() else {
        return;
    };
    let profile = note.profile.clone();
    let origin = note.origin.clone();
    c.load_webkit_answers(&profile, &origin, move |c| {
        if site_answers::answer(&note.profile, &note.origin, NOTIFICATIONS) != Some(true) {
            return;
        }
        let tab = c.webkit_notification_tab(&note.profile, &note.origin);
        let wire = next_wire();
        if let Some(replaced) = register(&note, &wire) {
            c.close_web_notification(&replaced);
        }
        count("workerShownNotification");
        if let Some(tab) = tab {
            c.show_web_notification(
                &tab,
                WebNote {
                    wire,
                    title: note.title,
                    body: note.body,
                    icon: None,
                    tag: note.tag,
                    silent: note.silent,
                    origin: note.origin,
                },
            );
        }
    });
}

pub fn open_worker_window(profile: &str, origin: Option<&str>, held: &str, url: &str) -> bool {
    let opener = origin
        .and_then(|origin| super::page::live_tab_for(profile, Some(origin)))
        .or_else(|| super::page::live_tab_for(profile, None));
    let Some((tab, sink)) = opener else {
        let Some(c) = coordinator() else {
            return false;
        };
        let (profile, held, url) = (profile.to_owned(), held.to_owned(), url.to_owned());
        c.post(move |c| c.open_worker_window_in_profile(&profile, &held, &url));
        return true;
    };
    sink(
        tab,
        super::WebKitEvent::OpenPopup {
            held: held.to_owned(),
            url: url.to_owned(),
            background: false,
        },
    );
    true
}

pub fn worker_window_for(
    state: &ardia_state::BrowserState,
    profile: &str,
) -> Option<(ardia_state::WindowId, ardia_state::ProfileId)> {
    let ordered = state.window_order.iter().chain(
        state
            .windows
            .keys()
            .filter(|id| !state.window_order.contains(id)),
    );
    for id in ordered {
        let Some(window) = state.window(id.as_str()) else {
            continue;
        };
        if window.kind == WindowKind::Main && state.engine_profile(&window.profile_id) == profile {
            return Some((id.clone(), window.profile_id.clone()));
        }
    }
    None
}

impl AppCoordinator {
    pub(crate) fn open_worker_window_in_profile(&self, profile: &str, held: &str, url: &str) {
        let state = self.store().snapshot();
        match worker_window_for(&state, profile) {
            Some((window, profile_id)) => {
                self.adopt_held_tab(window, profile_id, None, held, url.to_owned(), false)
            }
            None => super::page::drop_held(held),
        }
    }

    pub(crate) fn install_webkit_notifications(&self) {
        *COORDINATOR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(self.weak());
        let me = self.weak();
        crate::notifications::install_responder(Arc::new(move |response| {
            if let Some(c) = me.upgrade() {
                c.post(move |c| {
                    #[cfg(target_os = "macos")]
                    super::notification_hub::activate_on_click(&response.action);
                    c.handle_notification_response(&response);
                });
            }
        }));
    }

    fn webkit_notify_reply(&self, tab: &TabId, detail: Value) {
        services::run(tab, None, &reply_script(&detail), None);
    }

    fn webkit_tab_profile(&self, tab: &TabId) -> Option<(String, bool)> {
        let state = self.store().snapshot();
        let listed = state.tab(tab.as_str())?;
        Some((
            state.engine_profile(&listed.profile_id),
            listed.is_incognito(),
        ))
    }

    fn webkit_page_site(&self, tab: &TabId) -> Option<String> {
        services::page_url(tab).and_then(|url| url_origin(&url))
    }

    fn webkit_notification_tab(&self, profile: &str, origin: &str) -> Option<TabId> {
        let state = self.store().snapshot();
        let matching: Vec<&Arc<ardia_state::tabs::Tab>> = state
            .tabs
            .values()
            .filter(|tab| {
                state
                    .window(tab.window_id.as_str())
                    .is_some_and(|w| w.kind != WindowKind::Incognito)
                    && state.engine_profile(&tab.profile_id) == profile
                    && url_origin(&tab.url).as_deref() == Some(origin)
            })
            .collect();
        let active = matching.iter().find(|tab| {
            state
                .window(tab.window_id.as_str())
                .and_then(|w| w.active_tab())
                .is_some_and(|active| active == &tab.id)
        });
        active.or(matching.first()).map(|tab| tab.id.clone())
    }

    pub(crate) fn webkit_share_notification_permission(&self, tab: &TabId) {
        let Some(origin) = self.webkit_page_site(tab) else {
            return;
        };
        let Some((profile, _)) = self.webkit_tab_profile(tab) else {
            return;
        };
        let tab = tab.clone();
        self.load_webkit_answers(&profile.clone(), &origin.clone(), move |c| {
            if c.webkit_page_site(&tab).as_deref() != Some(origin.as_str()) {
                return;
            }
            let value = match site_answers::answer(&profile, &origin, NOTIFICATIONS) {
                Some(true) => "granted",
                Some(false) => "denied",
                None => "default",
            };
            log::debug!("{tab} shares notification permission {value} for {origin}");
            c.webkit_answers_changed(&profile, &origin);
            c.webkit_notify_reply(&tab, json!({ "type": "permission", "value": value }));
        });
    }

    pub(crate) fn webkit_notification(&self, tab: &TabId, message: &PageMessage) {
        let data = message.data.clone();
        let (Some(kind), Some(id)) = (
            data.get("type").and_then(Value::as_str).map(str::to_owned),
            data.get("id").and_then(Value::as_str).map(str::to_owned),
        ) else {
            return;
        };
        let page = self.webkit_page_site(tab);
        let Some(origin) = message.origin.clone().filter(|o| Some(o) == page.as_ref()) else {
            return;
        };
        let Some((profile, private)) = self.webkit_tab_profile(tab) else {
            return;
        };
        match kind.as_str() {
            "list" => {
                let items = scope_of(&data, &origin)
                    .map(|scope| listed(&profile, &scope, &text(&data, "tag")))
                    .unwrap_or_default();
                self.webkit_notify_reply(tab, json!({ "type": "list", "id": id, "items": items }));
            }
            "request" => self.request_webkit_notifications(tab, &id, &origin, &profile),
            "show" => {
                if private {
                    return;
                }
                let persistent = data.get("persistent").and_then(Value::as_bool) == Some(true);
                let scope = scope_of(&data, &origin);
                if persistent && scope.is_none() {
                    return;
                }
                let tab = tab.clone();
                self.load_webkit_answers(&profile.clone(), &origin.clone(), move |c| {
                    if site_answers::answer(&profile, &origin, NOTIFICATIONS) != Some(true)
                        || c.webkit_page_site(&tab).as_deref() != Some(origin.as_str())
                    {
                        return;
                    }
                    let wire = if persistent {
                        next_wire()
                    } else {
                        page_wire_id(&tab, &id)
                    };
                    if persistent && let Some(scope) = scope {
                        let entry = json!({
                            "title": text(&data, "title"),
                            "body": text(&data, "body"),
                            "icon": text(&data, "icon"),
                            "tag": text(&data, "tag"),
                            "data": data.get("data").cloned().unwrap_or(Value::Null),
                            "silent": data.get("silent").and_then(Value::as_bool).unwrap_or(false),
                            "requireInteraction": data.get("requireInteraction").and_then(Value::as_bool).unwrap_or(false),
                            "timestamp": data.get("timestamp").cloned().unwrap_or_else(|| json!(now_ms())),
                        });
                        let replaced = remember_shown(ShownEntry {
                            wire: wire.clone(),
                            profile: profile.clone(),
                            tag: text(&data, "tag"),
                            scope,
                            origin: origin.clone(),
                            entry,
                        });
                        if let Some(replaced) = replaced {
                            c.close_web_notification(&replaced);
                        }
                    }
                    let icon = Some(text(&data, "icon")).filter(|icon| !icon.is_empty());
                    c.show_web_notification(
                        &tab,
                        WebNote {
                            wire,
                            title: text(&data, "title"),
                            body: text(&data, "body"),
                            icon,
                            tag: text(&data, "tag"),
                            silent: data.get("silent").and_then(Value::as_bool).unwrap_or(false),
                            origin,
                        },
                    );
                    count(if persistent {
                        "workerNotification"
                    } else {
                        "notification"
                    });
                });
            }
            "close" => {
                let wire = if id.starts_with("wk-n") {
                    id.clone()
                } else {
                    page_wire_id(tab, &id)
                };
                if id.starts_with("wk-n") && !shows(&wire, &profile, &origin) {
                    return;
                }
                forget_shown(&wire);
                self.close_web_notification(&wire);
            }
            _ => {}
        }
    }

    fn request_webkit_notifications(&self, tab: &TabId, id: &str, origin: &str, profile: &str) {
        let tab = tab.clone();
        let id = id.to_owned();
        let origin = origin.to_owned();
        let profile = profile.to_owned();
        let document = with_book(|book| book.document(&tab));
        let consent = crate::counted::token();
        self.load_webkit_answers(&profile.clone(), &origin.clone(), move |c| {
            if with_book(|book| book.document(&tab)) != document {
                ardia_telemetry::counts::add_for(
                    consent.as_ref(),
                    "webkit_notification_asks_after_page_left",
                    1,
                );
                return;
            }
            if let Some(decided) = site_answers::answer(&profile, &origin, NOTIFICATIONS) {
                c.webkit_answers_changed(&profile, &origin);
                let value = if decided { "granted" } else { "denied" };
                c.webkit_notify_reply(&tab, json!({ "type": "answer", "id": id, "value": value }));
                return;
            }
            let request_id =
                match with_book(|book| book.ask_in(document, &tab, &id, &origin, &profile)) {
                    Asking::New(request_id) => request_id,
                    Asking::Joined | Asking::Gone => return,
                    Asking::Full => {
                        c.webkit_notify_reply(
                            &tab,
                            json!({ "type": "answer", "id": id, "value": "denied" }),
                        );
                        return;
                    }
                };
            let request = PermissionRequest {
                id: request_id,
                origin,
                permissions: vec![NOTIFICATIONS.into()],
                extra: Default::default(),
            };
            if c.turned_down_unasked(&request) {
                return;
            }
            if c.bridge.lock().prompts.permission(&tab, &request) {
                c.publish_prompts(&tab);
            }
        });
    }

    pub(crate) fn webkit_resolve_notification_permission(
        &self,
        request_id: &str,
        result: PermissionResult,
        remember: bool,
    ) -> bool {
        if !request_id.starts_with(REQUEST_PREFIX) {
            return false;
        }
        let Some(asked) = with_book(|book| book.asked.remove(request_id)) else {
            return true;
        };
        let allowed = result == PermissionResult::Accept;
        if remember && result != PermissionResult::Dismiss {
            self.set_webkit_answer(&asked.profile, &asked.origin, NOTIFICATIONS, Some(allowed));
        }
        if self.webkit_page_site(&asked.tab).as_deref() == Some(asked.origin.as_str()) {
            let value = if allowed { "granted" } else { "denied" };
            for page_id in &asked.page_ids {
                self.webkit_notify_reply(
                    &asked.tab,
                    json!({ "type": "answer", "id": page_id, "value": value }),
                );
            }
        }
        true
    }

    pub(crate) fn show_web_notification(&self, tab: &TabId, note: WebNote) {
        ardia_telemetry::counts::count("web_notifications_from_shim");
        let state = self.store().snapshot();
        let Some(listed) = state.tab(tab.as_str()) else {
            return;
        };
        let private_window = state
            .window(listed.window_id.as_str())
            .is_none_or(|w| w.kind == WindowKind::Incognito);
        if private_window {
            self.act_on_web_notification(&note.wire, "close");
            return;
        }
        crate::control_events::note_notification_shown(
            &state,
            tab,
            &note.origin,
            &note.title,
            &note.body,
        );
        let mac = mac_id(
            listed.profile_id.as_str(),
            &note.origin,
            &note.tag,
            &note.wire,
        );
        note_posted(&mac, &note.wire);
        let rich = RichNotification {
            id: mac,
            title: note.title.clone(),
            body: note.body.clone(),
            subtitle: Some(site_label(&note.origin)),
            silent: note.silent || ardia_state::mute::silenced(&state, listed),
            icon: None,
            thread: Some(note.origin.clone()),
            dismissible: true,
            info: vec![
                ("tabId".into(), tab.to_string()),
                ("windowId".into(), listed.window_id.to_string()),
                ("origin".into(), note.origin.clone()),
                ("engineId".into(), note.wire.clone()),
            ],
        };
        let consent = crate::counted::token();
        let sent = SentWeb {
            title_length: note.title.chars().count(),
            body_length: note.body.chars().count(),
            icon_requested: note.icon.is_some(),
            icon_failure: None,
        };
        let Some(icon) = note.icon else {
            post_web(&rich, sent, consent);
            return;
        };
        let done = Arc::new(AtomicBool::new(false));
        let me = self.weak();
        let fetched_done = Arc::clone(&done);
        let fetched_rich = rich.clone();
        let fetched_me = me.clone();
        let fetch = if is_remote_icon(&icon) {
            match (self.engine(), self.engine_profile(&listed.profile_id)) {
                (Some(engine), Some(profile)) => {
                    Some(engine.fetch_icon(profile, &icon, MAX_FETCHED_ICON_BYTES))
                }
                _ => {
                    post_web(
                        &rich,
                        SentWeb {
                            icon_failure: Some("download_failed"),
                            ..sent
                        },
                        consent,
                    );
                    return;
                }
            }
        } else {
            None
        };
        let (bytes_sent, bytes_arrived) = std::sync::mpsc::channel::<Option<Vec<u8>>>();
        if let Some(reply) = fetch {
            self.spawn(async move {
                let _ = bytes_sent.send(reply.await.ok().flatten());
            });
        } else {
            drop(bytes_sent);
        }
        let carried = crate::counted::carried();
        let fetched_sent = sent.clone();
        let fetched_consent = consent.clone();
        let spawned = std::thread::Builder::new()
            .name("ardia-notification-icon".into())
            .spawn(move || {
                let _counting = carried.enter();
                let (file, failure) = if is_remote_icon(&icon) {
                    let bytes = bytes_arrived.recv_timeout(ICON_TIMEOUT).ok().flatten();
                    let failure = fetched_icon_failure(bytes.as_deref());
                    (fetched_icon_file(&fetched_rich.id, bytes), failure)
                } else {
                    (
                        icon_file(&fetched_rich.id, &icon),
                        local_icon_failure(&icon),
                    )
                };
                if fetched_done.swap(true, Ordering::AcqRel) {
                    return;
                }
                if let Some(c) = fetched_me.upgrade() {
                    c.post(move |_| {
                        if posted_engine(&fetched_rich.id).as_deref()
                            == fetched_rich
                                .info
                                .iter()
                                .find(|(k, _)| k == "engineId")
                                .map(|(_, v)| v.as_str())
                        {
                            let failure = if file.is_some() {
                                None
                            } else {
                                Some(failure.unwrap_or("write_failed"))
                            };
                            post_web(
                                &RichNotification {
                                    icon: file,
                                    ..fetched_rich
                                },
                                SentWeb {
                                    icon_failure: failure,
                                    ..fetched_sent
                                },
                                fetched_consent,
                            );
                        }
                    });
                }
            });
        if spawned.is_err() {
            done.store(true, Ordering::Release);
            post_web(
                &rich,
                SentWeb {
                    icon_failure: Some("write_failed"),
                    ..sent
                },
                consent,
            );
            return;
        }
        let carried = crate::counted::carried();
        let _ = std::thread::Builder::new()
            .name("ardia-notification-icon-deadline".into())
            .spawn(move || {
                let _counting = carried.enter();
                std::thread::sleep(ICON_TIMEOUT);
                if done.swap(true, Ordering::AcqRel) {
                    return;
                }
                if let Some(c) = me.upgrade() {
                    c.post(move |_| {
                        if posted_engine(&rich.id).is_some() {
                            post_web(
                                &rich,
                                SentWeb {
                                    icon_failure: Some("download_failed"),
                                    ..sent
                                },
                                consent,
                            );
                        }
                    });
                }
            });
    }

    pub(crate) fn close_web_notification(&self, engine: &str) {
        let macs: Vec<String> = with_book(|book| {
            let macs: Vec<String> = book
                .posted
                .iter()
                .filter(|(_, p)| p.engine == engine)
                .map(|(mac, _)| mac.clone())
                .collect();
            for mac in &macs {
                book.posted.remove(mac);
            }
            macs
        });
        if !macs.is_empty() {
            notifier().remove(&macs);
        }
    }

    pub(crate) fn handle_notification_response(&self, response: &NotificationResponse) -> bool {
        if response.id == super::notification_hub::ENGINE_RESPONSE_ID {
            ardia_telemetry::counts::count("worker_notification_responses");
            return true;
        }
        if !response.id.starts_with("web:") {
            return false;
        }
        let info: HashMap<&str, &str> = response
            .info
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let engine = info.get("engineId").map(|e| (*e).to_owned());
        if let Some(engine) = &engine
            && posted_engine(&response.id).as_deref() == Some(engine.as_str())
        {
            with_book(|book| book.posted.remove(&response.id));
        }
        let state = self.store().snapshot();
        let tab = info
            .get("tabId")
            .and_then(|tab| state.tab(tab))
            .map(|tab| (tab.id.clone(), tab.window_id.clone()));
        if let Some((tab, window)) = &tab
            && response.action == "click"
        {
            count("notificationClicked");
            ardia_telemetry::counts::count("web_notification_clicks");
            self.dispatch_quietly(Action::ActivateTab { tab: tab.clone() });
            self.effect(ShellEffect::FocusWindow {
                window: window.clone(),
            });
            self.mark_dirty();
        }
        if let Some(engine) = engine {
            self.act_on_web_notification(&engine, &response.action);
        }
        true
    }

    pub(crate) fn act_on_web_notification(&self, wire: &str, action: &str) {
        if self.act_on_chromium_page_notification(wire, action) {
            return;
        }
        if super::notification_workers::act_worker(wire, action) {
            return;
        }
        if let Some(page) = forget_shown(wire) {
            super::notification_workers::act_persistent_page(
                &page.profile,
                &page.origin,
                &page.scope,
                page.entry
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                page.entry
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                &page.tag,
                action,
            );
            return;
        }
        if let Some((tab, id)) = live_page(wire) {
            let kind = if action == "click" { "click" } else { "close" };
            self.webkit_notify_reply(&tab, json!({ "type": kind, "id": id }));
        }
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_web_notification_reports_the_old_apps_fields() {
        use crate::notifications::{IconPosted, PostReport};
        let sent = SentWeb {
            title_length: 5,
            body_length: 12,
            icon_requested: true,
            icon_failure: None,
        };
        let props = web_failure_properties(
            &sent,
            true,
            &PostReport {
                failed: true,
                error_domain: Some("UNErrorDomain".into()),
                error_code: Some(1),
                icon: IconPosted::Rejected(Some(100)),
            },
        );
        assert_eq!(props["icon_status"], "attachment_rejected");
        assert_eq!(props["icon_error_code"], 100);
        assert_eq!(props["error_domain"], "UNErrorDomain");
        assert_eq!(props["error_code"], 1);
        assert_eq!(props["title_length"], 5);
        let mut keys: Vec<String> = props.keys().cloned().collect();
        keys.push("error_type".into());
        keys.sort_unstable();
        assert_eq!(
            keys,
            ardia_telemetry::schema::old_events()[WEB_NOTIFICATION_FAILED_EVENT].fields
        );
        let other = web_failure_properties(
            &SentWeb {
                icon_failure: Some("too_large"),
                ..sent
            },
            false,
            &PostReport {
                failed: true,
                error_domain: Some("SomeOtherDomain".into()),
                ..PostReport::default()
            },
        );
        assert_eq!(other["icon_status"], "too_large");
        assert_eq!(other["error_domain"], "other");
        assert!(!other.contains_key("error_code"));
        let plain = web_failure_properties(
            &SentWeb {
                icon_requested: false,
                ..sent
            },
            false,
            &PostReport::default(),
        );
        assert_eq!(plain["icon_status"], "none");
    }

    fn notes_app(launch: &str) -> (Arc<AppCoordinator>, TabId) {
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(
                    ardia_state::persistence::session::LoadOptions::default(),
                ),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch(launch),
        ));
        let engine: Arc<dyn ardia_engine::BrowserEngine> =
            Arc::new(ardia_engine::MockBrowserEngine::started());
        let app = AppCoordinator::new(store, engine, crate::CoordinatorConfig::default());
        app.start();
        app.pump();
        let window = app
            .dispatch_action(Action::OpenWindow {
                kind: WindowKind::Main,
                profile: None,
                url: Some("https://notes.example/".into()),
                frame: None,
            })
            .unwrap()
            .window
            .unwrap();
        app.pump();
        let tab = app
            .store()
            .snapshot()
            .active_tab(window.as_str())
            .unwrap()
            .id
            .clone();
        (app, tab)
    }

    fn taken(field: &str) -> u64 {
        ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref())
            .get(field)
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    #[test]
    fn every_web_notification_a_page_hands_over_is_counted_once() {
        let _started = crate::telemetry::test_client::start(true);
        let (app, tab) = notes_app("notes-from-shim");
        let _ = taken("web_notifications_from_shim");
        for n in 0..2 {
            app.show_web_notification(
                &tab,
                WebNote {
                    wire: format!("wk-shim-{n}"),
                    title: "Hi".into(),
                    body: "there".into(),
                    icon: None,
                    tag: String::new(),
                    silent: true,
                    origin: "https://notes.example".into(),
                },
            );
        }
        assert_eq!(taken("web_notifications_from_shim"), 2);
    }

    #[test]
    fn responses_to_notifications_the_engine_posted_are_counted_and_go_no_further() {
        let _started = crate::telemetry::test_client::start(true);
        let (app, _tab) = notes_app("notes-engine-response");
        let _ = taken("worker_notification_responses");
        assert!(app.handle_notification_response(&NotificationResponse {
            id: super::super::notification_hub::ENGINE_RESPONSE_ID.to_owned(),
            action: String::new(),
            info: Vec::new(),
        }));
        assert!(!app.handle_notification_response(&NotificationResponse {
            id: "other:1".to_owned(),
            action: "click".to_owned(),
            info: Vec::new(),
        }));
        assert_eq!(taken("worker_notification_responses"), 1);
    }

    #[test]
    fn icon_failures_are_named_like_the_old_shims() {
        assert_eq!(fetched_icon_failure(None), Some("download_failed"));
        assert_eq!(fetched_icon_failure(Some(&[])), Some("empty"));
        assert_eq!(fetched_icon_failure(Some(&[1, 2])), None);
        assert_eq!(local_icon_failure("nonsense"), Some("invalid_url"));
    }

    #[test]
    fn ids_follow_the_old_scheme() {
        assert_eq!(mac_id("work", "https://a.com", "", "w"), "web:w");
        assert_eq!(
            mac_id("work", "https://a.com", "t", "w1"),
            mac_id("work", "https://a.com", "t", "w2"),
            "a tag replaces the site's earlier notification in the same profile"
        );
        assert_ne!(
            mac_id("work", "https://a.com", "t", "w"),
            mac_id("home", "https://a.com", "t", "w"),
            "one profile's tag never replaces another profile's notification"
        );
        assert_ne!(
            mac_id("work", "https://a.com", "t", "w"),
            mac_id("work", "https://b.com", "t", "w")
        );
        assert!(mac_id("work", "https://a.com", "t", "w").starts_with("web:"));
        let tab = TabId::from("tab-mw-1");
        let wire = page_wire_id(&tab, "3");
        assert!(wire.starts_with("wk-n"));
        assert_eq!(live_page(&wire), Some((tab, "3".to_owned())));
        assert_eq!(live_page("wk-n0000-7"), None);
        assert!(
            reply_script(&json!({ "type": "permission" })).contains("ardia:notification-reply")
        );
        assert_eq!(site_label("https://a.com:8443"), "a.com:8443");
    }

    #[test]
    fn persistent_page_notifications_are_listed_and_replaced_by_tag() {
        let entry = |wire: &str, tag: &str| ShownEntry {
            wire: wire.into(),
            profile: "w10-notify".into(),
            tag: tag.into(),
            scope: "https://a.com/app/".into(),
            origin: "https://a.com".into(),
            entry: json!({ "title": wire }),
        };
        assert_eq!(remember_shown(entry("wk-n1", "x")), None);
        assert_eq!(remember_shown(entry("wk-n2", "y")), None);
        assert_eq!(
            remember_shown(entry("wk-n3", "x")).as_deref(),
            Some("wk-n1")
        );
        let items = listed("w10-notify", "https://a.com/app/", "");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1]["id"], "wk-n3");
        assert_eq!(listed("w10-notify", "https://a.com/app/", "y").len(), 1);
        assert!(shows("wk-n2", "w10-notify", "https://a.com"));
        assert!(!shows("wk-n2", "w10-notify", "https://b.com"));
        assert_eq!(forget_shown("wk-n2").map(|e| e.tag).as_deref(), Some("y"));
        assert!(!shows("wk-n2", "w10-notify", "https://a.com"));
        assert_eq!(
            scope_of(&json!({ "scope": "https://a.com/app/" }), "https://a.com").as_deref(),
            Some("https://a.com/app/")
        );
        assert_eq!(
            scope_of(&json!({ "scope": "https://b.com/" }), "https://a.com"),
            None
        );
    }

    #[test]
    fn a_new_document_cannot_take_an_older_documents_answer() {
        let tab = TabId::from("tab-ask-commit");
        let other = TabId::from("tab-ask-commit-other");
        let Asking::New(old) = with_book(|book| book.ask(&tab, "p1", "https://a.com", "p")) else {
            panic!("the first request should ask");
        };
        let Asking::New(kept) = with_book(|book| book.ask(&other, "p1", "https://a.com", "p"))
        else {
            panic!("another tab asks on its own");
        };
        assert_eq!(forget_asks(&tab), vec![old.clone()]);
        assert!(with_book(|book| !book.asked.contains_key(&old)));
        assert!(with_book(|book| book.asked.contains_key(&kept)));
        let Asking::New(fresh) = with_book(|book| book.ask(&tab, "p1", "https://a.com", "p"))
        else {
            panic!("the new document asks again");
        };
        assert_ne!(fresh, old);
        let page = include_str!("../../assets/webkit/notify_page.js");
        assert!(page.contains(r#"const id = "p" + token + "-" + ++next;"#));
        forget_asks(&tab);
        forget_asks(&other);
    }

    #[test]
    fn a_lookup_finishing_after_its_page_left_asks_nothing() {
        let tab = TabId::from("tab-ask-late-lookup");
        let asked_from = with_book(|book| book.document(&tab));
        assert!(forget_asks(&tab).is_empty());
        let late = with_book(|book| book.ask_in(asked_from, &tab, "pold-1", "https://a.com", "p"));
        assert!(matches!(late, Asking::Gone));
        assert!(with_book(|book| book.asked.values().all(|a| a.tab != tab)));
        let now = with_book(|book| book.document(&tab));
        let Asking::New(fresh) =
            with_book(|book| book.ask_in(now, &tab, "pnew-1", "https://a.com", "p"))
        else {
            panic!("the page there now still asks");
        };
        assert!(with_book(|book| book.asked.contains_key(&fresh)));
        forget_asks(&tab);
    }

    #[test]
    fn concurrent_requests_from_one_tab_and_origin_share_one_prompt() {
        let mut book = Book::default();
        let tab = TabId::from("tab-ask-1");
        let first = book.ask(&tab, "1", "https://a.com", "p");
        let Asking::New(request_id) = first else {
            panic!("the first request should ask");
        };
        assert_eq!(book.ask(&tab, "2", "https://a.com", "p"), Asking::Joined);
        assert!(matches!(
            book.ask(&tab, "3", "https://b.com", "p"),
            Asking::New(_)
        ));
        assert!(matches!(
            book.ask(&TabId::from("tab-ask-2"), "4", "https://a.com", "p"),
            Asking::New(_)
        ));
        assert_eq!(book.asked[&request_id].page_ids, vec!["1", "2"]);
        for n in 2..WAITERS_PER_PROMPT {
            assert_eq!(
                book.ask(&tab, &format!("x{n}"), "https://a.com", "p"),
                Asking::Joined
            );
        }
        assert_eq!(book.ask(&tab, "over", "https://a.com", "p"), Asking::Full);
    }

    #[test]
    fn data_uri_icons_become_files() {
        use base64::Engine as _;
        let wide = png_of(200, 100);
        let uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&wide)
        );
        let id = format!("web:work|https://a.com#t{}", std::process::id());
        let file = icon_file(&id, &uri).unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".png"));
        assert!(
            !name.contains("a-com") && !name.contains("work"),
            "the icon's file name doesn't spell out the site or profile: {name}"
        );
        let slashed = icon_file("web:a/b", &uri).unwrap();
        let dashed = icon_file("web:a-b", &uri).unwrap();
        let _ = std::fs::remove_file(&slashed);
        let _ = std::fs::remove_file(&dashed);
        assert_ne!(
            slashed, dashed,
            "two notifications never share an icon file"
        );
        let made = image::load_from_memory(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!((made.width(), made.height()), (ICON_SIDE, ICON_SIDE));
        let _ = std::fs::remove_file(file);
        assert!(icon_file("web:z", "data:image/png;base64,iVBORw0KGgo=").is_none());
        assert!(icon_file("web:y", "javascript:alert(1)").is_none());
        assert_eq!(percent_decode("a%20b"), b"a b");
    }

    fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    #[test]
    fn fetched_icons_are_fitted_like_the_old_favicon_store() {
        let small = image::load_from_memory(&icon_png(&png_of(16, 16)).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (16, 16));
        let tall = image::load_from_memory(&icon_png(&png_of(50, 300)).unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(tall.dimensions(), (64, 64));
        assert_eq!(tall.get_pixel(0, 32)[3], 0);
        assert_eq!(tall.get_pixel(32, 32)[3], 255);
        assert!(icon_png(b"not an image").is_none());
        assert!(fetched_icon_file("web:a", None).is_none());
        assert!(fetched_icon_file("web:b", Some(Vec::new())).is_none());
        assert!(fetched_icon_file("web:c", Some(vec![0; MAX_FETCHED_ICON_BYTES + 1])).is_none());
        let file = fetched_icon_file("web:d", Some(png_of(128, 128))).unwrap();
        let _ = std::fs::remove_file(file);
        assert!(is_remote_icon("https://a.example/i.png"));
        assert!(!is_remote_icon("data:image/png;base64,"));
    }

    #[test]
    fn worker_windows_open_in_the_first_main_window_of_the_profile() {
        use ardia_state::ids::IdGen;
        use ardia_state::persistence::session::{LoadOptions, SessionData};
        use ardia_state::{BrowserState, BrowserStore};
        let store = BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("w10n"),
        );
        let state = store.snapshot();
        assert!(worker_window_for(&state, "").is_none());
        let _ = store.dispatch(Action::OpenWindow {
            kind: WindowKind::Incognito,
            profile: None,
            url: None,
            frame: None,
        });
        let _ = store.dispatch(Action::OpenWindow {
            kind: WindowKind::Main,
            profile: None,
            url: None,
            frame: None,
        });
        let state = store.snapshot();
        let main = state
            .window_order
            .iter()
            .find(|id| {
                state
                    .window(id.as_str())
                    .is_some_and(|w| w.kind == WindowKind::Main)
            })
            .cloned()
            .unwrap();
        let profile = state.window(main.as_str()).unwrap().profile_id.clone();
        let engine = state.engine_profile(&profile);
        assert_eq!(worker_window_for(&state, &engine), Some((main, profile)));
        assert!(worker_window_for(&state, "someone-else").is_none());
    }
}
