#[cfg(target_os = "macos")]
pub mod native;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ardia_engine::{EngineTabId, Services};
use ardia_state::engines::tab_engine;
use ardia_state::model::PageEngine;
use ardia_state::{ProfileId, TabId};
use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::telemetry::{self, SiteDataCarry, SiteDataChromiumWrites, SiteDataSkip};
use crate::coordinator::AppCoordinator;

pub const DOC: &str = "site-data-carry.json";
pub const DOC_VERSION: u64 = 1;
pub const CARRY_DEADLINE: Duration = Duration::from_millis(1500);
pub const LOOKUP_DEADLINE: Duration = Duration::from_millis(400);
pub const SAVE_DELAY: Duration = Duration::from_secs(5);
pub const MAX_SITES: usize = 400;
pub const MAX_ORIGINS: usize = 6;
pub const MAX_HOPS: usize = 6;
pub const MAX_COOKIE_KEYS: usize = 20_000;
pub const MAX_STORAGE_ORIGINS: usize = 400;
pub const TOUCH_STEP_MS: f64 = 5_000.0;
pub const HOP_WINDOW_MS: f64 = 3.0 * 60_000.0;
pub const WEBKIT_PURGE_WINDOW_MS: f64 = 7.0 * 24.0 * 60.0 * 60_000.0;
pub const MAX_READ_DOMAINS: usize = 64;
pub const MAX_WEBKIT_COOKIES: usize = 4000;
pub const MAX_EXPORTED: usize = 500;
pub const RECENT_LIMIT: usize = 30;

pub type Base = BTreeMap<String, String>;
type DomainGroup = (Vec<String>, Vec<String>, HashSet<String>);
pub type StillWanted = std::rc::Rc<dyn Fn() -> bool>;
type ChromiumWritten = (u64, u64, u64, HashSet<String>, u64, u64);
pub type StorageItems = Vec<(String, String)>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub expires: f64,
    #[serde(default)]
    pub session: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub secure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_key: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_key_opaque: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StorageChange {
    pub set: StorageItems,
    pub remove: Vec<String>,
}

pub fn fingerprint_of(text: &str) -> String {
    let mut low: u32 = 0x811c9dc5;
    let mut high: u32 = 0x050c5d1f;
    let mut length = 0u32;
    for code in text.encode_utf16() {
        let code = code as u32;
        low = (low ^ code).wrapping_mul(0x01000193);
        high = (high ^ code).wrapping_mul(0x01000193);
        high ^= low >> 15;
        length += 1;
    }
    format!("{}.{}.{}", base36(high), base36(low), base36(length))
}

fn base36(mut value: u32) -> String {
    if value == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while value > 0 {
        out.push(digits[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

pub fn cookie_key(cookie: &PageCookie) -> String {
    let path = if cookie.path.is_empty() {
        "/"
    } else {
        &cookie.path
    };
    format!(
        "{}\u{1}{}\u{1}{path}",
        cookie.name,
        cookie.domain.to_lowercase()
    )
}

pub fn domain_of_key(key: &str) -> &str {
    key.split('\u{1}').nth(1).unwrap_or("")
}

pub fn cookie_fingerprint(cookie: &PageCookie) -> String {
    let expiry = if cookie.session || cookie.expires <= 0.0 || !cookie.expires.is_finite() {
        "s".to_owned()
    } else {
        format!("{}", (cookie.expires / 60.0).floor() as i64)
    };
    format!("{}|{expiry}", fingerprint_of(&cookie.value))
}

pub fn storage_fingerprint(value: &str) -> String {
    fingerprint_of(value)
}

pub fn usable_cookie(cookie: &PageCookie, now_seconds: f64) -> bool {
    !cookie.name.is_empty()
        && !cookie.domain.is_empty()
        && cookie.partition_key.as_ref().is_none_or(Value::is_null)
        && cookie.partition_key_opaque != Some(true)
        && (cookie.session || cookie.expires <= 0.0 || cookie.expires > now_seconds)
}

pub fn cookie_map(cookies: &[PageCookie], now_seconds: f64) -> BTreeMap<String, PageCookie> {
    cookies
        .iter()
        .filter(|c| usable_cookie(c, now_seconds))
        .map(|c| (cookie_key(c), c.clone()))
        .collect()
}

pub fn storage_map(items: &StorageItems) -> BTreeMap<String, String> {
    items.iter().cloned().collect()
}

pub fn bare_domain(domain: &str) -> String {
    domain.trim_matches('.').to_lowercase()
}

pub fn covered_by(domain: &str, domains: &[String]) -> bool {
    let bare = domain.to_lowercase();
    let bare = bare.trim_start_matches('.');
    !bare.is_empty()
        && domains
            .iter()
            .any(|d| bare == d || bare.ends_with(&format!(".{d}")))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merged<T> {
    pub put: Vec<(String, T)>,
    pub drop: Vec<(String, T)>,
    pub base: Base,
    pub conflicts: u64,
    pub held: u64,
}

pub fn merge_into<T: Clone>(
    source: &BTreeMap<String, T>,
    dest: &BTreeMap<String, T>,
    base: &Base,
    fingerprint: impl Fn(&T) -> String,
    source_wins: bool,
    source_drops_count: bool,
) -> Merged<T> {
    let mut merged = Merged {
        put: Vec::new(),
        drop: Vec::new(),
        base: base.clone(),
        conflicts: 0,
        held: 0,
    };
    let mut keys: Vec<&String> = Vec::new();
    let mut seen: HashSet<&String> = HashSet::new();
    for key in source.keys().chain(dest.keys()).chain(base.keys()) {
        if seen.insert(key) {
            keys.push(key);
        }
    }
    for key in keys {
        let s = source.get(key);
        let d = dest.get(key);
        let sf = s.map(&fingerprint);
        let df = d.map(&fingerprint);
        let bf = base.get(key).cloned();
        if sf == df {
            match sf {
                None => {
                    merged.base.remove(key);
                }
                Some(f) => {
                    merged.base.insert(key.clone(), f);
                }
            }
            continue;
        }
        if sf == bf {
            continue;
        }
        if s.is_none() && !source_drops_count {
            merged.held += 1;
            continue;
        }
        if df != bf {
            merged.conflicts += 1;
            if !source_wins {
                continue;
            }
        }
        if let Some(s) = s {
            merged.put.push((key.clone(), s.clone()));
        } else if let Some(d) = d {
            merged.drop.push((key.clone(), d.clone()));
        }
        match sf {
            None => {
                merged.base.remove(key);
            }
            Some(f) => {
                merged.base.insert(key.clone(), f);
            }
        }
    }
    merged
}

pub fn settled_base(before: &Base, merged: &Base, moved: &[String], landed: bool) -> Base {
    if landed {
        return merged.clone();
    }
    let mut next = merged.clone();
    for key in moved {
        match before.get(key) {
            None => {
                next.remove(key);
            }
            Some(value) => {
                next.insert(key.clone(), value.clone());
            }
        }
    }
    next
}

pub fn scoped_base(base: &Base, domains: &[String]) -> Base {
    base.iter()
        .filter(|(key, _)| covered_by(domain_of_key(key), domains))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn chromium_cookie(cookie: &PageCookie) -> Value {
    let path = if cookie.path.is_empty() {
        "/".to_owned()
    } else {
        cookie.path.clone()
    };
    let host_only = !cookie.domain.starts_with('.');
    let host = if cookie.domain.contains(':') && !cookie.domain.starts_with('[') {
        format!("[{}]", cookie.domain)
    } else {
        cookie.domain.clone()
    };
    let mut out = json!({
        "name": cookie.name,
        "value": cookie.value,
        "path": path,
        "secure": cookie.secure,
        "httpOnly": cookie.http_only,
    });
    if host_only {
        out["url"] = json!(format!(
            "{}://{host}{path}",
            if cookie.secure { "https" } else { "http" }
        ));
    } else {
        out["domain"] = json!(cookie.domain);
    }
    let same_site = cookie
        .same_site
        .clone()
        .filter(|s| !(s == "None" && !cookie.secure));
    if let Some(same_site) = same_site {
        out["sameSite"] = json!(same_site);
    }
    if !(cookie.session || cookie.expires <= 0.0) {
        out["expires"] = json!(cookie.expires);
    }
    out
}

pub fn removal(cookie: &PageCookie) -> Value {
    json!({
        "name": cookie.name,
        "domain": cookie.domain,
        "path": if cookie.path.is_empty() { "/" } else { &cookie.path },
    })
}

pub fn keep_chromium_same_site(carried: &PageCookie, present: Option<&PageCookie>) -> PageCookie {
    let Some(present) = present else {
        return carried.clone();
    };
    let carried_same_site = carried.same_site.as_deref();
    match present.same_site.as_deref() {
        None if carried_same_site == Some("Lax") => PageCookie {
            same_site: None,
            ..carried.clone()
        },
        Some("None") if carried_same_site.is_none() && carried.secure => PageCookie {
            same_site: Some("None".into()),
            ..carried.clone()
        },
        _ => carried.clone(),
    }
}

pub fn cookie_from_devtools(value: &Value) -> Option<PageCookie> {
    let name = value.get("name")?.as_str()?.to_owned();
    let expires = value.get("expires").and_then(Value::as_f64).unwrap_or(-1.0);
    let session = value
        .get("session")
        .and_then(Value::as_bool)
        .unwrap_or(expires <= 0.0);
    Some(PageCookie {
        name,
        value: value.get("value")?.as_str()?.to_owned(),
        domain: value.get("domain")?.as_str()?.to_owned(),
        path: value
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("/")
            .to_owned(),
        expires,
        session,
        http_only: value
            .get("httpOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        secure: value
            .get("secure")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        same_site: value
            .get("sameSite")
            .and_then(Value::as_str)
            .map(str::to_owned),
        partition_key: value.get("partitionKey").cloned().filter(|v| !v.is_null()),
        partition_key_opaque: value.get("partitionKeyOpaque").and_then(Value::as_bool),
    })
}

pub fn export_wire(cookie: &PageCookie) -> Value {
    let same_site = cookie
        .same_site
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_else(|| "unspecified".into());
    let mut entry = json!({
        "name": cookie.name,
        "value": cookie.value,
        "domain": cookie.domain,
        "path": if cookie.path.is_empty() { "/" } else { &cookie.path },
        "secure": cookie.secure,
        "httpOnly": cookie.http_only,
        "sameSite": same_site,
        "sourceScheme": if cookie.secure { "secure" } else { "nonSecure" },
    });
    if !cookie.session && cookie.expires > 0.0 {
        entry["expires"] = json!(cookie.expires * 1000.0);
    }
    entry
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineTimes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chromium: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webkit: Option<f64>,
}

impl EngineTimes {
    pub fn get(&self, engine: PageEngine) -> Option<f64> {
        match engine {
            PageEngine::Chromium => self.chromium,
            PageEngine::Webkit => self.webkit,
        }
    }

    pub fn set(&mut self, engine: PageEngine, at: f64) {
        match engine {
            PageEngine::Chromium => self.chromium = Some(at),
            PageEngine::Webkit => self.webkit = Some(at),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SiteEntry {
    #[serde(default)]
    pub at: EngineTimes,
    #[serde(default)]
    pub carried: EngineTimes,
    #[serde(default)]
    pub origins: Vec<String>,
    #[serde(default)]
    pub hops: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileLedger {
    #[serde(default)]
    pub sites: BTreeMap<String, SiteEntry>,
    #[serde(default)]
    pub cookies: Base,
    #[serde(default)]
    pub storage: BTreeMap<String, Base>,
}

pub type Ledger = BTreeMap<String, ProfileLedger>;

fn other(engine: PageEngine) -> PageEngine {
    ardia_state::engines::other_engine(engine)
}

fn push_capped(list: &mut Vec<String>, value: &str, cap: usize) -> bool {
    if list.iter().any(|v| v == value) {
        return false;
    }
    list.push(value.to_owned());
    if list.len() > cap {
        let extra = list.len() - cap;
        list.drain(..extra);
    }
    true
}

pub fn site_entry<'a>(ledger: &'a mut Ledger, profile: &str, site: &str) -> &'a mut SiteEntry {
    ledger
        .entry(profile.to_owned())
        .or_default()
        .sites
        .entry(site.to_owned())
        .or_default()
}

fn recent(entry: &SiteEntry) -> f64 {
    [
        entry.at.chromium,
        entry.at.webkit,
        entry.carried.chromium,
        entry.carried.webkit,
    ]
    .into_iter()
    .flatten()
    .fold(0.0, f64::max)
}

pub fn trim_sites(profile: &mut ProfileLedger) {
    if profile.sites.len() <= MAX_SITES {
        return;
    }
    let mut names: Vec<(String, f64)> = profile
        .sites
        .iter()
        .map(|(name, entry)| (name.clone(), recent(entry)))
        .collect();
    names.sort_by(|a, b| a.1.total_cmp(&b.1));
    let extra = names.len() - MAX_SITES;
    for (name, _) in names.into_iter().take(extra) {
        profile.sites.remove(&name);
    }
}

pub fn touch(
    ledger: &mut Ledger,
    profile: &str,
    site: &str,
    engine: PageEngine,
    now: f64,
    origin: Option<&str>,
) -> bool {
    let entry = site_entry(ledger, profile, site);
    let mut changed = false;
    let last = entry.at.get(engine).unwrap_or(0.0);
    if now - last >= TOUCH_STEP_MS || now < last {
        entry.at.set(engine, now);
        changed = true;
    }
    if let Some(origin) = origin
        && push_capped(&mut entry.origins, origin, MAX_ORIGINS)
    {
        changed = true;
    }
    if changed && let Some(profile) = ledger.get_mut(profile) {
        trim_sites(profile);
    }
    changed
}

pub fn note_origin(ledger: &mut Ledger, profile: &str, site: &str, origin: &str) -> bool {
    push_capped(
        &mut site_entry(ledger, profile, site).origins,
        origin,
        MAX_ORIGINS,
    )
}

pub fn add_hop(ledger: &mut Ledger, profile: &str, site: &str, hop: &str) -> bool {
    site != hop && push_capped(&mut site_entry(ledger, profile, site).hops, hop, MAX_HOPS)
}

fn webkit_time_recorded(data_dir: Option<&Path>, profile: &str, site: &str) -> bool {
    with_ledger(data_dir, |ledger| {
        ledger
            .get(profile)
            .and_then(|p| p.sites.get(site))
            .and_then(|entry| entry.at.get(PageEngine::Webkit))
            .is_some_and(|at| at > 0.0)
    })
}

pub fn needs_carry(entry: Option<&SiteEntry>, to: PageEngine, open_in_source: bool) -> bool {
    let Some(entry) = entry else {
        return true;
    };
    let Some(carried) = entry.carried.get(to) else {
        return true;
    };
    open_in_source || entry.at.get(other(to)).unwrap_or(0.0) > carried
}

pub fn source_is_newer(
    entry: Option<&SiteEntry>,
    to: PageEngine,
    open_in_source: bool,
    open_in_dest: bool,
) -> bool {
    if open_in_source != open_in_dest {
        return open_in_source;
    }
    let source = entry.and_then(|e| e.at.get(other(to))).unwrap_or(0.0);
    let dest = entry.and_then(|e| e.at.get(to)).unwrap_or(0.0);
    source >= dest
}

pub fn trusts_drops_from(from: PageEngine, last_used: Option<f64>, now: f64) -> bool {
    from == PageEngine::Chromium || now - last_used.unwrap_or(0.0) < WEBKIT_PURGE_WINDOW_MS
}

fn reach_owners(profile: &ProfileLedger) -> HashMap<String, Vec<String>> {
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    for (site, entry) in &profile.sites {
        let mut domains: Vec<&String> = vec![site];
        domains.extend(entry.hops.iter());
        let mut seen = HashSet::new();
        for domain in domains {
            if seen.insert(domain) {
                owners.entry(domain.clone()).or_default().push(site.clone());
            }
        }
    }
    owners
}

fn owners_of(domain: &str, owners: &HashMap<String, Vec<String>>) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = domain.to_lowercase().trim_start_matches('.').to_owned();
    while !rest.is_empty() {
        if let Some(list) = owners.get(&rest) {
            found.extend(list.iter().cloned());
        }
        rest = match rest.find('.') {
            Some(dot) => rest[dot + 1..].to_owned(),
            None => String::new(),
        };
    }
    found
}

fn over_cap(cookies: usize, origins: usize) -> bool {
    cookies > MAX_COOKIE_KEYS || origins > MAX_STORAGE_ORIGINS
}

pub fn cap_bases(profile: &mut ProfileLedger) {
    if !over_cap(profile.cookies.len(), profile.storage.len()) {
        return;
    }
    let owners = reach_owners(profile);
    let mut groups: BTreeMap<String, DomainGroup> = BTreeMap::new();
    for key in profile.cookies.keys() {
        let domain = domain_of_key(key).to_owned();
        let group = groups.entry(domain.clone()).or_insert_with(|| {
            (
                Vec::new(),
                Vec::new(),
                owners_of(&domain, &owners).into_iter().collect(),
            )
        });
        group.0.push(key.clone());
    }
    for origin in profile.storage.keys() {
        let host = url::Url::parse(origin)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let group = groups.entry(host.clone()).or_insert_with(|| {
            (
                Vec::new(),
                Vec::new(),
                owners_of(&host, &owners).into_iter().collect(),
            )
        });
        group.1.push(origin.clone());
    }
    let mut live: HashMap<String, usize> = HashMap::new();
    let mut by_site: HashMap<String, Vec<String>> = HashMap::new();
    let mut doomed: Vec<String> = Vec::new();
    for (domain, (_, _, owners)) in &groups {
        if owners.is_empty() {
            doomed.push(domain.clone());
            continue;
        }
        live.insert(domain.clone(), owners.len());
        for site in owners {
            by_site
                .entry(site.clone())
                .or_default()
                .push(domain.clone());
        }
    }
    let drop = |profile: &mut ProfileLedger, domain: &str| {
        if let Some((cookies, origins, _)) = groups.get(domain) {
            for key in cookies {
                profile.cookies.remove(key);
            }
            for origin in origins {
                profile.storage.remove(origin);
            }
        }
    };
    for domain in &doomed {
        drop(profile, domain);
    }
    let mut names: Vec<(String, f64)> = profile
        .sites
        .iter()
        .map(|(name, entry)| (name.clone(), recent(entry)))
        .collect();
    names.sort_by(|a, b| a.1.total_cmp(&b.1));
    for (name, _) in names {
        if !over_cap(profile.cookies.len(), profile.storage.len()) {
            return;
        }
        profile.sites.remove(&name);
        for domain in by_site.get(&name).cloned().unwrap_or_default() {
            let left = live.get(&domain).copied().unwrap_or(1).saturating_sub(1);
            live.insert(domain.clone(), left);
            if left == 0 {
                drop(profile, &domain);
            }
        }
    }
}

pub fn forget_session_cookies(ledger: &mut Ledger) {
    for profile in ledger.values_mut() {
        profile
            .cookies
            .retain(|_, fingerprint| !fingerprint.ends_with("|s"));
    }
}

pub fn read_ledger(text: &str) -> Ledger {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Ledger::new();
    };
    let Some(profiles) = value.get("profiles").and_then(Value::as_object) else {
        return Ledger::new();
    };
    let mut ledger = Ledger::new();
    for (name, value) in profiles {
        let Ok(mut profile) = serde_json::from_value::<ProfileLedger>(value.clone()) else {
            continue;
        };
        for entry in profile.sites.values_mut() {
            let keep = |list: &mut Vec<String>, cap: usize| {
                if list.len() > cap {
                    let extra = list.len() - cap;
                    list.drain(..extra);
                }
            };
            keep(&mut entry.origins, MAX_ORIGINS);
            keep(&mut entry.hops, MAX_HOPS);
        }
        trim_sites(&mut profile);
        cap_bases(&mut profile);
        ledger.insert(name.clone(), profile);
    }
    forget_session_cookies(&mut ledger);
    ledger
}

pub fn ledger_json(ledger: &Ledger) -> String {
    json!({ "profiles": ledger, "version": DOC_VERSION }).to_string()
}

pub fn web_origin(url: &str) -> Option<String> {
    super::site_settings::origin_of(url)
}

pub fn host_of_origin(origin: &str) -> String {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .unwrap_or_default()
}

pub async fn with_deadline<T: 'static>(
    work: impl Future<Output = T> + 'static,
    limit: Duration,
    fallback: T,
) -> T {
    let timeout = crate::counted::sleep_under("ardia-site-data-deadline", limit);
    let work = work.fuse();
    let timeout = timeout.fuse();
    futures::pin_mut!(work, timeout);
    futures::select! {
        answer = work => answer,
        _ = timeout => fallback,
    }
}

#[derive(Default)]
struct Book {
    ledger: Option<Ledger>,
    path: Option<PathBuf>,
    domains: HashMap<String, String>,
    save_pending: bool,
    trails: HashMap<TabId, Vec<(String, f64)>>,
    under_way: HashMap<String, u64>,
    next_carry: u64,
    commits: HashMap<String, CommitLog>,
    clears: HashMap<String, u64>,
    clearing: HashMap<String, usize>,
    writing: HashMap<String, usize>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

fn with_book<T>(run: impl FnOnce(&mut Book) -> T) -> T {
    let mut guard = BOOK.lock();
    run(guard.get_or_insert_with(Book::default))
}

pub(crate) fn carry_under_way(key: &str) -> bool {
    with_book(|book| book.under_way.contains_key(key))
}

struct RunningCarry {
    generation: u64,
    still: Option<StillWanted>,
    claim: std::rc::Weak<CarryClaim>,
    result: CarryResult,
}

type CarryResult = Rc<Settlement>;

#[derive(Default)]
struct Settlement {
    carry: std::cell::Cell<Option<SiteDataCarry>>,
    waiting: std::cell::RefCell<Vec<oneshot::Sender<()>>>,
}

impl Settlement {
    fn get(&self) -> Option<SiteDataCarry> {
        self.carry.get()
    }

    fn settle(&self, carry: SiteDataCarry) {
        if self.carry.get().is_none() {
            self.carry.set(Some(carry));
        }
        self.wake();
    }

    fn wake(&self) {
        for waiting in self.waiting.borrow_mut().drain(..) {
            let _ = waiting.send(());
        }
    }

    fn signal(&self) -> oneshot::Receiver<()> {
        let (wake, signal) = oneshot::channel();
        self.waiting.borrow_mut().push(wake);
        signal
    }
}

thread_local! {
    static RUNNING_CARRIES: std::cell::RefCell<HashMap<String, RunningCarry>> =
        std::cell::RefCell::new(HashMap::new());
}

fn running_carry(key: &str) -> Option<(bool, std::rc::Weak<CarryClaim>, CarryResult)> {
    let generation = with_book(|book| book.under_way.get(key).copied())?;
    RUNNING_CARRIES.with(|running| {
        let running = running.borrow();
        let carry = running.get(key).filter(|c| c.generation == generation)?;
        let wanted = carry.still.as_ref().is_none_or(|still| still());
        Some((wanted, carry.claim.clone(), Rc::clone(&carry.result)))
    })
}

#[cfg(test)]
fn running_carry_wanted(key: &str) -> Option<bool> {
    running_carry(key).map(|(wanted, _, _)| wanted)
}

fn until_settled(
    claim: std::rc::Weak<CarryClaim>,
    result: CarryResult,
) -> LocalBoxFuture<'static, SiteDataCarry> {
    async move {
        if result.get().is_none() && claim.strong_count() > 0 {
            let signal = result.signal();
            let _ = with_deadline(signal, CARRY_DEADLINE, Ok(())).await;
        }
        result.get().unwrap_or_default()
    }
    .boxed_local()
}

fn claimed_carry<F: Future<Output = SiteDataCarry> + 'static>(
    key: String,
    still: Option<StillWanted>,
    work: impl FnOnce(Rc<CarryClaim>) -> F,
) -> LocalBoxFuture<'static, SiteDataCarry> {
    let running = running_carry(&key);
    if let Some((true, claim, result)) = running {
        return until_settled(claim, result);
    }
    if running.is_none() && carry_under_way(&key) {
        return super::site_sync::until_carried(key);
    }
    let generation = with_book(|book| {
        book.next_carry += 1;
        book.under_way.insert(key.clone(), book.next_carry);
        book.next_carry
    });
    let result: CarryResult = Rc::default();
    let claim = Rc::new(CarryClaim {
        key: key.clone(),
        generation,
        result: Rc::clone(&result),
    });
    RUNNING_CARRIES.with(|running| {
        running.borrow_mut().insert(
            key,
            RunningCarry {
                generation,
                still,
                claim: Rc::downgrade(&claim),
                result,
            },
        )
    });
    let work = work(Rc::clone(&claim));
    async move {
        let carry = work.await;
        claim.settle(carry);
        drop(claim);
        carry
    }
    .boxed_local()
}

pub const CLEAR_WAIT: Duration = Duration::from_millis(1500);

pub fn clear_epoch(profile: &str) -> u64 {
    with_book(|book| book.clears.get(profile).copied().unwrap_or(0))
}

fn clearing_now(profile: &str) -> bool {
    with_book(|book| book.clearing.contains_key(profile))
}

fn writes_in_flight(profile: &str) -> usize {
    with_book(|book| book.writing.get(profile).copied().unwrap_or(0))
}

pub fn write_allowed(profile: &str, epoch: u64) -> bool {
    with_book(|book| {
        book.clears.get(profile).copied().unwrap_or(0) == epoch
            && !book.clearing.contains_key(profile)
    })
}

fn claim_write(profile: &str, epoch: u64) -> Option<WriteClaim> {
    with_book(|book| {
        let current = book.clears.get(profile).copied().unwrap_or(0);
        if current != epoch || book.clearing.contains_key(profile) {
            return None;
        }
        *book.writing.entry(profile.to_owned()).or_insert(0) += 1;
        Some(WriteClaim(profile.to_owned()))
    })
}

struct WriteClaim(String);

impl Drop for WriteClaim {
    fn drop(&mut self) {
        with_book(|book| {
            if let Some(count) = book.writing.get_mut(&self.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    book.writing.remove(&self.0);
                }
            }
        });
    }
}

async fn settle_clears(profile: &str) {
    let began = Instant::now();
    while clearing_now(profile) && began.elapsed() < CLEAR_WAIT {
        let _ = super::site_sync::sleeper(super::site_sync::UNDER_WAY_POLL).await;
    }
}

pub fn begin_site_data_clear(profile: &str) -> LocalBoxFuture<'static, bool> {
    let consent = ardia_telemetry::counts::consent_in_scope();
    with_book(|book| {
        *book.clears.entry(profile.to_owned()).or_insert(0) += 1;
        *book.clearing.entry(profile.to_owned()).or_insert(0) += 1;
    });
    #[cfg(target_os = "macos")]
    {
        let cancelled = native::cancel_queued_writes(profile);
        if cancelled > 0 {
            ardia_telemetry::counts::add_for(
                consent.as_ref(),
                "site_data_writes_cancelled_by_clear",
                cancelled as u64,
            );
        }
    }
    let profile = profile.to_owned();
    ardia_telemetry::counts::counting_in(consent, async move {
        let began = Instant::now();
        while writes_in_flight(&profile) > 0 {
            if began.elapsed() >= CLEAR_WAIT {
                telemetry::note_site_data_skip(SiteDataSkip::ClearWaitTimeout);
                return false;
            }
            let _ = super::site_sync::sleeper(super::site_sync::UNDER_WAY_POLL).await;
        }
        true
    })
    .boxed_local()
}

pub fn clear_one_site(
    engine: Arc<dyn ardia_engine::BrowserEngine>,
    dir: String,
    carry_profile: String,
    origin: String,
) -> LocalBoxFuture<'static, ardia_engine::EngineResult<Value>> {
    let settled = begin_site_data_clear(&carry_profile);
    async move {
        let _ = settled.await;
        let cleared = Services::new(engine.as_ref(), &dir)
            .sites()
            .clear_data(&origin)
            .await;
        end_site_data_clear(None, &carry_profile, false, false);
        cleared
    }
    .boxed_local()
}

pub fn end_site_data_clear(data_dir: Option<&Path>, profile: &str, site_data: bool, history: bool) {
    with_book(|book| {
        *book.clears.entry(profile.to_owned()).or_insert(0) += 1;
        if let Some(count) = book.clearing.get_mut(profile) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                book.clearing.remove(profile);
            }
        }
    });
    if !site_data && !history {
        return;
    }
    with_ledger(data_dir, |ledger| {
        if let Some(p) = ledger.get_mut(profile) {
            if site_data {
                p.cookies.clear();
                p.storage.clear();
            }
            if history {
                p.sites.clear();
            }
        }
    });
    save_now();
}

const MAX_RECENT_COMMITS: usize = 64;

#[derive(Default)]
struct CommitLog {
    count: u64,
    recent: std::collections::VecDeque<(u64, Vec<String>, Vec<String>)>,
}

fn commit_count(profile: &str) -> u64 {
    with_book(|book| book.commits.get(profile).map_or(0, |log| log.count))
}

fn note_commit(profile: &str, domains: &[String], origins: &[String]) {
    with_book(|book| {
        let log = book.commits.entry(profile.to_owned()).or_default();
        log.count += 1;
        let at = log.count;
        log.recent
            .push_back((at, domains.to_vec(), origins.to_vec()));
        if log.recent.len() > MAX_RECENT_COMMITS {
            log.recent.pop_front();
        }
    });
}

fn shares_domain(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| covered_by(x, b)) || b.iter().any(|y| covered_by(y, a))
}

fn committed_since(profile: &str, seen: u64, domains: &[String], origins: &[String]) -> bool {
    with_book(|book| {
        let Some(log) = book.commits.get(profile) else {
            return false;
        };
        if log.count == seen {
            return false;
        }
        let since: Vec<_> = log.recent.iter().filter(|(at, _, _)| *at > seen).collect();
        if (since.len() as u64) < log.count - seen {
            return true;
        }
        since
            .iter()
            .any(|(_, committed_domains, committed_origins)| {
                shares_domain(committed_domains, domains)
                    || committed_origins.iter().any(|o| origins.contains(o))
            })
    })
}

#[derive(Default)]
struct Lane {
    busy: bool,
    waiting: std::collections::VecDeque<oneshot::Sender<()>>,
}

thread_local! {
    static COMMIT_LANES: std::cell::RefCell<HashMap<String, Lane>> =
        std::cell::RefCell::new(HashMap::new());
}

struct LaneTurn {
    profile: String,
}

impl Drop for LaneTurn {
    fn drop(&mut self) {
        let _ = COMMIT_LANES.try_with(|lanes| {
            let mut lanes = lanes.borrow_mut();
            let Some(lane) = lanes.get_mut(&self.profile) else {
                return;
            };
            while let Some(next) = lane.waiting.pop_front() {
                if next.send(()).is_ok() {
                    return;
                }
            }
            lanes.remove(&self.profile);
        });
    }
}

fn enter_commit_lane(profile: &str) -> LocalBoxFuture<'static, LaneTurn> {
    let profile = profile.to_owned();
    let waiting = COMMIT_LANES.with(|lanes| {
        let mut lanes = lanes.borrow_mut();
        let lane = lanes.entry(profile.clone()).or_default();
        if !lane.busy {
            lane.busy = true;
            return None;
        }
        let (turn, wait) = oneshot::channel();
        lane.waiting.push_back(turn);
        Some(wait)
    });
    async move {
        let mut queued = QueuedForLane {
            profile: profile.clone(),
            wait: waiting,
        };
        if let Some(wait) = queued.wait.as_mut() {
            let _ = wait.await;
        }
        queued.wait = None;
        LaneTurn { profile }
    }
    .boxed_local()
}

struct QueuedForLane {
    profile: String,
    wait: Option<oneshot::Receiver<()>>,
}

impl Drop for QueuedForLane {
    fn drop(&mut self) {
        if let Some(mut wait) = self.wait.take()
            && matches!(wait.try_recv(), Ok(Some(())))
        {
            drop(LaneTurn {
                profile: std::mem::take(&mut self.profile),
            });
        }
    }
}

struct CarryClaim {
    key: String,
    generation: u64,
    result: CarryResult,
}

impl CarryClaim {
    fn settle(&self, carry: SiteDataCarry) {
        self.result.settle(carry);
    }
}

impl Drop for CarryClaim {
    fn drop(&mut self) {
        self.result.wake();
        with_book(|book| {
            if book.under_way.get(&self.key) == Some(&self.generation) {
                book.under_way.remove(&self.key);
            }
        });
        let _ = RUNNING_CARRIES.try_with(|running| {
            let mut running = running.borrow_mut();
            if running
                .get(&self.key)
                .is_some_and(|carry| carry.generation == self.generation)
            {
                running.remove(&self.key);
            }
        });
    }
}

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

pub(crate) fn with_ledger<T>(data_dir: Option<&Path>, run: impl FnOnce(&mut Ledger) -> T) -> T {
    with_book(|book| {
        if book.ledger.is_none() {
            let path = data_dir.map(|dir| dir.join(DOC));
            let text = path
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            book.ledger = Some(read_ledger(&text));
            book.path = path;
        }
        run(book.ledger.get_or_insert_with(Ledger::new))
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static SAVES_ASKED: std::cell::RefCell<Vec<Option<ardia_telemetry::Consent>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn save_now() {
    let consent = ardia_telemetry::counts::consent_in_scope();
    #[cfg(test)]
    SAVES_ASKED.with(|asked| asked.borrow_mut().push(consent.clone()));
    save_now_under(consent);
}

fn save_now_under(consent: Option<ardia_telemetry::Consent>) {
    let (path, text) = with_book(|book| {
        book.save_pending = false;
        (
            book.path.clone(),
            book.ledger.as_ref().map(ledger_json).unwrap_or_default(),
        )
    });
    let Some(path) = path else {
        return;
    };
    let saving = consent.clone();
    let started = crate::counted::thread_under("ardia-site-data-save", consent, move || {
        write_ledger_file(&path, &text, saving)
    });
    if let Err(problem) = started {
        log::debug!("the site data ledger save didn't start: {problem}");
    }
}

fn write_ledger_file(path: &Path, text: &str, consent: Option<ardia_telemetry::Consent>) {
    let staging = path.with_extension("json.tmp");
    if std::fs::write(&staging, text).is_ok() {
        let _ = std::fs::rename(&staging, path);
    } else {
        ardia_telemetry::counts::counting_under(consent, || {
            telemetry::note_site_data_skip(SiteDataSkip::Failure);
        });
    }
}

pub(crate) fn save_soon() {
    let start = with_book(|book| !std::mem::replace(&mut book.save_pending, true));
    if start {
        let consent = ardia_telemetry::counts::consent_in_scope();
        let saving = consent.clone();
        let started =
            crate::counted::thread_under("ardia-site-data-save-soon", consent, move || {
                std::thread::sleep(SAVE_DELAY);
                save_now_under(saving);
            });
        if let Err(problem) = started {
            log::debug!("the site data ledger save didn't start: {problem}");
        }
    }
}

pub fn site_of_host(host: &str) -> String {
    let bare = bare_domain(host);
    with_book(|book| book.domains.get(&bare).cloned()).unwrap_or(bare)
}

pub fn knows_host(host: &str) -> bool {
    with_book(|book| book.domains.contains_key(&bare_domain(host)))
}

pub fn remember_domain(host: &str, domain: &str) {
    let bare = bare_domain(host);
    let site = bare_domain(domain);
    if bare.is_empty() || site.is_empty() || !(bare == site || bare.ends_with(&format!(".{site}")))
    {
        return;
    }
    with_book(|book| {
        if book.domains.len() >= 4000
            && let Some(first) = book.domains.keys().next().cloned()
        {
            book.domains.remove(&first);
        }
        book.domains.insert(bare, site);
    });
}

#[derive(Clone, Debug, Default)]
struct ChromiumRead {
    cookies: Vec<PageCookie>,
    storage: BTreeMap<String, Option<StorageItems>>,
    page: Option<EngineTabId>,
}

#[derive(Clone, Debug, Default)]
pub struct WebKitRead {
    pub cookies: Vec<PageCookie>,
    pub storage: BTreeMap<String, Option<StorageItems>>,
}

struct CarryWrite {
    profile: String,
    site: String,
    to: PageEngine,
    epoch: u64,
    data_dir: Option<PathBuf>,
    put: Vec<PageCookie>,
    drop: Vec<PageCookie>,
    storage: BTreeMap<String, StorageChange>,
    page: Option<EngineTabId>,
    cookie_base: Base,
    cookies: Merged<PageCookie>,
    storage_merges: Vec<(String, Base, Merged<String>)>,
    conflicts: u64,
    writing: bool,
    present: Vec<PageCookie>,
    still: Option<StillWanted>,
    carrying: Option<Rc<CarryClaim>>,
    turn: Option<LaneTurn>,
    domains: Vec<String>,
    origins: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WebKitWritten {
    pub cookies: u64,
    pub removed: u64,
    pub storage: u64,
}

fn parse_items(value: &Value) -> Option<StorageItems> {
    let list = value
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())?;
    Some(
        list.iter()
            .filter_map(|pair| {
                let pair = pair.as_array()?;
                Some((
                    pair.first()?.as_str()?.to_owned(),
                    pair.get(1)?.as_str()?.to_owned(),
                ))
            })
            .collect(),
    )
}

impl AppCoordinator {
    pub fn carries_site_data(&self) -> bool {
        self.store()
            .snapshot()
            .settings
            .engine_switch_carries_site_data
    }

    fn engine_profile_name(&self, profile: &ProfileId) -> String {
        self.store().snapshot().engine_profile(profile)
    }

    pub(crate) fn note_site_visit(&self, tab: &TabId, engine: PageEngine, url: &str) {
        let state = self.store().snapshot();
        let Some(listed) = state.tab(tab.as_str()) else {
            return;
        };
        if listed.is_incognito() {
            return;
        }
        let Some(origin) = web_origin(url) else {
            return;
        };
        let host = host_of_origin(&origin);
        let learn = self.learn_domains(vec![host.clone()]);
        self.spawn_under(crate::counted::token(), learn);
        let profile = state.engine_profile(&listed.profile_id);
        let site = site_of_host(&host);
        let now = now_ms();
        let data_dir = self.config().data_dir.clone();
        let mut changed = with_ledger(data_dir.as_deref(), |ledger| {
            touch(ledger, &profile, &site, engine, now, Some(&origin))
        });
        let hop = with_book(|book| {
            let trail = book.trails.entry(tab.clone()).or_default();
            if trail.last().map(|(s, _)| s.as_str()) != Some(site.as_str()) {
                trail.push((site.clone(), now));
                if trail.len() > 3 {
                    trail.remove(0);
                }
            }
            match trail.as_slice() {
                [(a, at), (b, _), (c, _)] if a == c && b != c && now - at < HOP_WINDOW_MS => {
                    Some((c.clone(), b.clone()))
                }
                _ => None,
            }
        });
        if let Some((site, hop)) = hop {
            changed |= with_ledger(data_dir.as_deref(), |ledger| {
                add_hop(ledger, &profile, &site, &hop)
            });
        }
        if changed {
            save_soon();
        }
        let gone: Vec<TabId> = with_book(|book| {
            book.trails
                .keys()
                .filter(|t| state.tab(t.as_str()).is_none())
                .cloned()
                .collect()
        });
        if !gone.is_empty() {
            with_book(|book| {
                for tab in gone {
                    book.trails.remove(&tab);
                }
            });
        }
    }

    pub(crate) fn learn_domains(&self, hosts: Vec<String>) -> LocalBoxFuture<'static, ()> {
        let wanted: Vec<String> = hosts
            .into_iter()
            .map(|h| bare_domain(&h))
            .filter(|h| !h.is_empty() && !knows_host(h))
            .take(256)
            .collect();
        let Some(engine) = self.engine().filter(|_| !wanted.is_empty()) else {
            return futures::future::ready(()).boxed_local();
        };
        let reply = Services::new(engine.as_ref(), "")
            .sites()
            .registrable_domains(&wanted);
        let work = async move {
            if let Ok(value) = reply.await
                && let Some(domains) = value.get("domains").and_then(Value::as_array)
            {
                for (host, domain) in wanted.iter().zip(domains) {
                    if let Some(domain) = domain.as_str() {
                        remember_domain(host, domain);
                    }
                }
            }
        };
        with_deadline(work, LOOKUP_DEADLINE, ()).boxed_local()
    }

    fn live_chromium_pages(&self, profile: &str) -> Vec<(EngineTabId, Option<String>)> {
        let state = self.store().snapshot();
        #[expect(
            clippy::needless_collect,
            reason = "the collect releases the bridge lock before the state lookups"
        )]
        let bound: Vec<(TabId, EngineTabId)> = self
            .bridge
            .lock()
            .tabs
            .iter()
            .map(|(tab, engine_tab)| (tab.clone(), *engine_tab))
            .collect();
        bound
            .into_iter()
            .filter_map(|(tab, engine_tab)| {
                let listed = state.tab(tab.as_str())?;
                (!listed.is_incognito()
                    && state.engine_profile(&listed.profile_id) == profile
                    && tab_engine(&state, tab.as_str()) == PageEngine::Chromium)
                    .then(|| (engine_tab, web_origin(&listed.url)))
            })
            .collect()
    }

    pub(crate) fn open_in(&self, profile: &str, site: &str, engine: PageEngine) -> bool {
        let state = self.store().snapshot();
        state.tabs.values().any(|tab| {
            !tab.is_incognito()
                && state.engine_profile(&tab.profile_id) == profile
                && web_origin(&tab.url).is_some_and(|o| site_of_host(&host_of_origin(&o)) == site)
                && tab_engine(&state, tab.id.as_str()) == engine
                && (super::page::has(&tab.id) || self.engine_tab(&tab.id).is_some())
        })
    }

    fn profile_dir_of(&self, profile: &str) -> Option<String> {
        let state = self.store().snapshot();
        let id = state
            .profiles
            .values()
            .find(|p| p.engine_profile() == profile)
            .map(|p| p.id.clone())?;
        self.service_profile_dir(&id)
    }

    fn cookies_blocked(&self, profile: &str, origin: &str) -> LocalBoxFuture<'static, bool> {
        let (Some(engine), Some(dir)) = (self.engine(), self.profile_dir_of(profile)) else {
            return futures::future::ready(false).boxed_local();
        };
        let reply = Services::new(engine.as_ref(), &dir)
            .sites()
            .settings(origin);
        async move {
            reply
                .await
                .ok()
                .and_then(|v| {
                    v.get("cookies")?
                        .get("value")?
                        .as_str()
                        .map(|s| s == "block")
                })
                .unwrap_or(false)
        }
        .boxed_local()
    }

    fn read_chromium(
        &self,
        profile: &str,
        domains: &[String],
        origins: &[String],
    ) -> LocalBoxFuture<'static, Option<ChromiumRead>> {
        let Some(engine) = self.engine() else {
            return futures::future::ready(None).boxed_local();
        };
        let pages: Vec<EngineTabId> = self
            .live_chromium_pages(profile)
            .into_iter()
            .take(3)
            .map(|(tab, _)| tab)
            .collect();
        let dir = self.profile_dir_of(profile);
        let wanted: Vec<String> = domains
            .iter()
            .map(|d| d.to_lowercase())
            .filter(|d| !d.is_empty())
            .take(MAX_READ_DOMAINS)
            .collect();
        let origins = origins.to_vec();
        async move {
            let began = Instant::now();
            let mut read: Option<(EngineTabId, Vec<PageCookie>)> = None;
            for page in &pages {
                let answer = engine
                    .devtools_call(
                        *page,
                        "Network.getAllCookies",
                        None,
                        Duration::from_millis(1000),
                    )
                    .await;
                if let Ok(answer) = answer
                    && let Some(list) = answer.get("cookies").and_then(Value::as_array)
                {
                    let cookies = list
                        .iter()
                        .filter_map(cookie_from_devtools)
                        .filter(|c| covered_by(&bare_domain(&c.domain), &wanted))
                        .collect();
                    read = Some((*page, cookies));
                    break;
                }
            }
            if !wanted.is_empty() && !pages.is_empty() {
                telemetry::note_cookie_jar_read(
                    read.is_some(),
                    began.elapsed().as_secs_f64() * 1000.0,
                );
            }
            let (page, cookies) = read?;
            let mut storage = BTreeMap::new();
            if let Some(dir) = dir {
                for origin in origins {
                    let reply = Services::new(engine.as_ref(), &dir)
                        .sites()
                        .read_storage(&origin)
                        .await;
                    storage.insert(origin, reply.ok().as_ref().and_then(parse_items));
                }
            }
            Some(ChromiumRead {
                cookies,
                storage,
                page: Some(page),
            })
        }
        .boxed_local()
    }

    fn read_webkit(
        &self,
        profile: &str,
        domains: &[String],
        origins: &[String],
    ) -> LocalBoxFuture<'static, Option<WebKitRead>> {
        #[cfg(target_os = "macos")]
        {
            native::read(profile, domains, origins)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (profile, domains, origins);
            futures::future::ready(None).boxed_local()
        }
    }

    fn write_webkit(
        &self,
        profile: &str,
        epoch: u64,
        set: Vec<PageCookie>,
        remove: Vec<PageCookie>,
        storage: BTreeMap<String, StorageChange>,
        still: Option<StillWanted>,
    ) -> LocalBoxFuture<'static, Option<WebKitWritten>> {
        #[cfg(target_os = "macos")]
        {
            native::write(profile, epoch, set, remove, storage, still)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (profile, epoch, set, remove, storage, still);
            futures::future::ready(None).boxed_local()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_chromium(
        &self,
        profile: &str,
        epoch: u64,
        page: Option<EngineTabId>,
        set: Vec<PageCookie>,
        remove: Vec<PageCookie>,
        storage: BTreeMap<String, StorageChange>,
        present: Vec<PageCookie>,
        still: Option<StillWanted>,
    ) -> LocalBoxFuture<'static, Option<ChromiumWritten>> {
        let Some(engine) = self.engine() else {
            return futures::future::ready(None).boxed_local();
        };
        let dir = self.profile_dir_of(profile);
        let profile = profile.to_owned();
        let allowed =
            move || write_allowed(&profile, epoch) && still.as_ref().is_none_or(|still| still());
        async move {
            let mut cookies = 0;
            let mut removed = 0;
            let mut same_site_kept = 0;
            let mut replaced = 0;
            if let Some(page) = page {
                if !set.is_empty() || !remove.is_empty() {
                    if !allowed() {
                        return None;
                    }
                    let now_seconds = now_ms() / 1000.0;
                    let present: HashMap<String, &PageCookie> = present
                        .iter()
                        .filter(|c| usable_cookie(c, now_seconds))
                        .map(|c| (cookie_key(c), c))
                        .collect();
                    let sent: Vec<PageCookie> = set
                        .iter()
                        .map(|c| keep_chromium_same_site(c, present.get(&cookie_key(c)).copied()))
                        .collect();
                    let sets: Vec<_> = sent
                        .iter()
                        .map(|cookie| {
                            engine.devtools_call(
                                page,
                                "Network.setCookie",
                                Some(chromium_cookie(cookie)),
                                Duration::from_millis(1000),
                            )
                        })
                        .collect();
                    let removals: Vec<_> = remove
                        .iter()
                        .map(|cookie| {
                            engine.devtools_call(
                                page,
                                "Network.deleteCookies",
                                Some(removal(cookie)),
                                Duration::from_millis(1000),
                            )
                        })
                        .collect();
                    let (answers, removed_answers) = futures::future::join(
                        futures::future::join_all(sets),
                        futures::future::join_all(removals),
                    )
                    .await;
                    if answers.iter().chain(&removed_answers).all(Result::is_err) {
                        return None;
                    }
                    cookies = answers
                        .iter()
                        .filter(|answer| {
                            answer
                                .as_ref()
                                .is_ok_and(|a| a.get("success") == Some(&Value::Bool(true)))
                        })
                        .count() as u64;
                    removed = removed_answers.iter().filter(|a| a.is_ok()).count() as u64;
                    if cookies >= sent.len() as u64 {
                        same_site_kept =
                            sent.iter().zip(&set).filter(|(s, c)| s != c).count() as u64;
                        replaced = set
                            .iter()
                            .filter(|c| {
                                present
                                    .get(&cookie_key(c))
                                    .is_some_and(|p| p.value != c.value)
                            })
                            .count() as u64;
                    }
                }
            } else if !set.is_empty() || !remove.is_empty() {
                return None;
            }
            let mut stored = 0;
            let mut landed = HashSet::new();
            if let Some(dir) = dir {
                for (origin, change) in storage {
                    if !allowed() {
                        break;
                    }
                    let wanted = (change.set.len() + change.remove.len()) as u64;
                    let set = Value::Array(change.set.iter().map(|(k, v)| json!([k, v])).collect());
                    let reply = Services::new(engine.as_ref(), &dir)
                        .sites()
                        .write_storage(&origin, set, &change.remove)
                        .await;
                    let reply = reply.ok();
                    let stopped = reply
                        .as_ref()
                        .and_then(|v| v.get("stoppedByClear").and_then(Value::as_bool))
                        == Some(true);
                    let written = reply
                        .and_then(|v| v.get("written").and_then(Value::as_u64))
                        .unwrap_or(0);
                    stored += written;
                    if stopped {
                        ardia_telemetry::counts::count("site_data_writes_stopped_by_engine_clear");
                        break;
                    }
                    if written >= wanted {
                        landed.insert(origin);
                    }
                }
            }
            Some((cookies, removed, stored, landed, same_site_kept, replaced))
        }
        .boxed_local()
    }

    fn export_webkit_cookies(
        &self,
        profile: &str,
        cookies: Vec<PageCookie>,
    ) -> LocalBoxFuture<'static, u64> {
        let (Some(engine), Some(dir)) = (self.engine(), self.profile_dir_of(profile)) else {
            return futures::future::ready(0).boxed_local();
        };
        let wire: Vec<Value> = cookies.iter().take(MAX_EXPORTED).map(export_wire).collect();
        if wire.is_empty() {
            return futures::future::ready(0).boxed_local();
        }
        let reply = Services::new(engine.as_ref(), &dir).call_secret(
            "ac_cookies_import",
            json!({ "cookies": wire, "replaceOlder": true }),
        );
        async move {
            let Ok(value) = reply.await else {
                return 0;
            };
            let imported = value.get("imported").and_then(Value::as_u64).unwrap_or(0);
            let replaced = value.get("replaced").and_then(Value::as_u64).unwrap_or(0);
            let same_site_kept = value
                .get("sameSiteKept")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            for _ in 0..replaced.min(MAX_EXPORTED as u64) {
                telemetry::note_webkit_count("cookieReplaced");
            }
            for _ in 0..same_site_kept.min(replaced).min(MAX_EXPORTED as u64) {
                telemetry::note_webkit_count("cookieSameSiteKept");
            }
            imported + replaced
        }
        .boxed_local()
    }

    pub fn carry_site(
        self: &Arc<Self>,
        profile: String,
        site: String,
        to: PageEngine,
        origin: Option<String>,
    ) -> LocalBoxFuture<'static, SiteDataCarry> {
        self.carry_site_while(profile, site, to, origin, None)
    }

    fn carry_site_while(
        self: &Arc<Self>,
        profile: String,
        site: String,
        to: PageEngine,
        origin: Option<String>,
        still: Option<StillWanted>,
    ) -> LocalBoxFuture<'static, SiteDataCarry> {
        if !self.carries_site_data() {
            return futures::future::ready(SiteDataCarry::default()).boxed_local();
        }
        let key = format!("{profile}|{site}|{to:?}");
        let me = Arc::clone(self);
        let consent = ardia_telemetry::counts::consent_in_scope();
        let running = still.clone();
        claimed_carry(key, running, move |carrying| {
            ardia_telemetry::counts::counting_in(consent, async move {
                me.carry_now(&profile, &site, to, origin.as_deref(), still, carrying)
                    .await
            })
        })
    }

    async fn carry_now(
        self: &Arc<Self>,
        profile: &str,
        site: &str,
        to: PageEngine,
        origin: Option<&str>,
        still: Option<StillWanted>,
        carrying: Rc<CarryClaim>,
    ) -> SiteDataCarry {
        let wanted = || still.as_ref().is_none_or(|still| still());
        let data_dir = self.config().data_dir.clone();
        settle_clears(profile).await;
        let epoch = clear_epoch(profile);
        let entry = with_ledger(data_dir.as_deref(), |ledger| {
            if let Some(origin) = origin {
                note_origin(ledger, profile, site, origin);
            }
            site_entry(ledger, profile, site).clone()
        });
        let mut known: Vec<String> = origin.map(str::to_owned).into_iter().collect();
        for o in &entry.origins {
            if !known.contains(o) {
                known.push(o.clone());
            }
        }
        let mut candidates: Vec<String> = vec![site.to_owned()];
        for hop in &entry.hops {
            if !candidates.contains(hop) {
                candidates.push(hop.clone());
            }
        }
        let mut origins = Vec::new();
        let mut blocked_hosts = Vec::new();
        for (i, o) in known.iter().enumerate() {
            if self.cookies_blocked(profile, o).await {
                if i == 0 && origin.is_some() {
                    telemetry::note_site_data_skip(SiteDataSkip::Blocked);
                    return SiteDataCarry::default();
                }
                blocked_hosts.push(host_of_origin(o));
            } else {
                origins.push(o.clone());
            }
        }
        let mut domains = Vec::new();
        for d in &candidates {
            let blocked = self.cookies_blocked(profile, &format!("https://{d}")).await
                || self.cookies_blocked(profile, &format!("http://{d}")).await;
            if blocked {
                blocked_hosts.push(d.clone());
            } else {
                domains.push(d.clone());
            }
        }
        let seen = commit_count(profile);
        let mut chromium = self.read_chromium(profile, &domains, &origins).await;
        let mut webkit = self.read_webkit(profile, &domains, &origins).await;
        let turn = enter_commit_lane(profile).await;
        if committed_since(profile, seen, &domains, &origins) {
            chromium = self.read_chromium(profile, &domains, &origins).await;
            webkit = self.read_webkit(profile, &domains, &origins).await;
        }
        let Some(mut webkit) = webkit else {
            return SiteDataCarry::default();
        };
        let mut chromium = chromium;
        let reaches = |cookie: &PageCookie, host: &str| {
            let domain = bare_domain(&cookie.domain);
            domain == host
                || domain.ends_with(&format!(".{host}"))
                || (cookie.domain.starts_with('.')
                    && (host == domain || host.ends_with(&format!(".{domain}"))))
        };
        let jar_before = webkit.cookies.len() + chromium.as_ref().map_or(0, |c| c.cookies.len());
        if !blocked_hosts.is_empty() {
            webkit
                .cookies
                .retain(|c| !blocked_hosts.iter().any(|h| reaches(c, h)));
            if let Some(chromium) = &mut chromium {
                chromium
                    .cookies
                    .retain(|c| !blocked_hosts.iter().any(|h| reaches(c, h)));
            }
        }
        let jar_after = webkit.cookies.len() + chromium.as_ref().map_or(0, |c| c.cookies.len());
        telemetry::note_site_data_blocked_cookies((jar_before - jar_after) as u64);
        let from = other(to);
        let now = now_ms();
        let now_seconds = now / 1000.0;
        let cookie_base = with_ledger(data_dir.as_deref(), |ledger| {
            let p = ledger.entry(profile.to_owned()).or_default();
            let scoped = scoped_base(&p.cookies, &domains);
            scoped
                .into_iter()
                .filter(|(key, _)| {
                    !blocked_hosts
                        .iter()
                        .any(|h| covered_by(domain_of_key(key), std::slice::from_ref(h)))
                })
                .collect::<Base>()
        });
        let Some(chromium) = chromium else {
            if from == PageEngine::Chromium {
                telemetry::note_site_data_skip(SiteDataSkip::ChromiumUnreadable);
                return SiteDataCarry::default();
            }
            let changed: Vec<PageCookie> = cookie_map(&webkit.cookies, now_seconds)
                .into_iter()
                .filter(|(key, c)| cookie_base.get(key) != Some(&cookie_fingerprint(c)))
                .map(|(_, c)| c)
                .collect();
            if !wanted() {
                return SiteDataCarry::default();
            }
            let Some(claim) = claim_write(profile, epoch) else {
                ardia_telemetry::counts::count("site_data_carries_dropped_by_clear");
                return SiteDataCarry::default();
            };
            let export = self.export_webkit_cookies(profile, changed);
            let (finished, exported) = oneshot::channel();
            let consent = ardia_telemetry::counts::consent_in_scope();
            self.spawn_under(consent, async move {
                let cookies = export.await;
                std::mem::drop(turn);
                std::mem::drop(claim);
                carrying.settle(SiteDataCarry {
                    cookies,
                    ..SiteDataCarry::default()
                });
                std::mem::drop(carrying);
                let _ = finished.send(cookies);
            });
            let cookies = exported.await.unwrap_or(0);
            if cookies > 0 && !webkit_time_recorded(data_dir.as_deref(), profile, site) {
                telemetry::note_site_data_chromium_writes(SiteDataChromiumWrites {
                    no_webkit_record: cookies,
                    ..SiteDataChromiumWrites::default()
                });
            }
            telemetry::note_site_data_skip(SiteDataSkip::CookieOnlyFallback);
            let carry = SiteDataCarry {
                cookies,
                ..SiteDataCarry::default()
            };
            telemetry::note_site_data_carry(PageEngine::Chromium, carry);
            return carry;
        };
        let open_source = self.open_in(profile, site, from);
        let open_dest = self.open_in(profile, site, to);
        let wins = source_is_newer(Some(&entry), to, open_source, open_dest);
        let drops = trusts_drops_from(from, entry.at.get(from), now);
        let (source_cookies, dest_cookies, source_storage, dest_storage) =
            if from == PageEngine::Chromium {
                (
                    &chromium.cookies,
                    &webkit.cookies,
                    &chromium.storage,
                    &webkit.storage,
                )
            } else {
                (
                    &webkit.cookies,
                    &chromium.cookies,
                    &webkit.storage,
                    &chromium.storage,
                )
            };
        let cookies = merge_into(
            &cookie_map(source_cookies, now_seconds),
            &cookie_map(dest_cookies, now_seconds),
            &cookie_base,
            cookie_fingerprint,
            wins,
            drops,
        );
        let mut conflicts = cookies.conflicts;
        let mut held = cookies.held;
        let mut storage: BTreeMap<String, StorageChange> = BTreeMap::new();
        let mut storage_merges: Vec<(String, Base, Merged<String>)> = Vec::new();
        let storage_bases = with_ledger(data_dir.as_deref(), |ledger| {
            ledger
                .entry(profile.to_owned())
                .or_default()
                .storage
                .clone()
        });
        for o in &origins {
            let (Some(Some(s)), Some(Some(d))) = (source_storage.get(o), dest_storage.get(o))
            else {
                continue;
            };
            let before = storage_bases.get(o).cloned().unwrap_or_default();
            let merged = merge_into(
                &storage_map(s),
                &storage_map(d),
                &before,
                |v: &String| storage_fingerprint(v),
                wins,
                drops,
            );
            conflicts += merged.conflicts;
            held += merged.held;
            if !merged.put.is_empty() || !merged.drop.is_empty() {
                storage.insert(
                    o.clone(),
                    StorageChange {
                        set: merged.put.clone(),
                        remove: merged.drop.iter().map(|(k, _)| k.clone()).collect(),
                    },
                );
            }
            storage_merges.push((o.clone(), before, merged));
        }
        if held > 0 {
            telemetry::note_site_data_skip(SiteDataSkip::UntrustedDrops);
        }
        let put: Vec<PageCookie> = cookies.put.iter().map(|(_, c)| c.clone()).collect();
        let drop: Vec<PageCookie> = cookies.drop.iter().map(|(_, c)| c.clone()).collect();
        let writing = !put.is_empty() || !drop.is_empty() || !storage.is_empty();
        if !wanted() {
            return SiteDataCarry::default();
        }
        let Some(claim) = claim_write(profile, epoch) else {
            ardia_telemetry::counts::count("site_data_carries_dropped_by_clear");
            return SiteDataCarry::default();
        };
        let plan = CarryWrite {
            profile: profile.to_owned(),
            site: site.to_owned(),
            to,
            epoch,
            data_dir,
            put,
            drop,
            storage,
            page: chromium.page,
            cookie_base,
            cookies,
            storage_merges,
            conflicts,
            writing,
            present: chromium.cookies.clone(),
            still: still.clone(),
            carrying: Some(carrying),
            turn: Some(turn),
            domains: domains.clone(),
            origins: origins.clone(),
        };
        let (finished, settled) = oneshot::channel();
        let me = Arc::clone(self);
        let consent = ardia_telemetry::counts::consent_in_scope();
        self.spawn_under(consent, async move {
            let carry = me.write_carry(plan, claim).await;
            let _ = finished.send(carry);
        });
        settled.await.unwrap_or_default()
    }

    async fn write_carry(self: Arc<Self>, plan: CarryWrite, claim: WriteClaim) -> SiteDataCarry {
        let carrying = plan.carrying.clone();
        let carry = self.write_carry_now(plan, claim).await;
        if let Some(carrying) = carrying {
            carrying.settle(carry);
        }
        carry
    }

    async fn write_carry_now(
        self: Arc<Self>,
        plan: CarryWrite,
        claim: WriteClaim,
    ) -> SiteDataCarry {
        let CarryWrite {
            profile,
            site,
            to,
            epoch,
            data_dir,
            put,
            drop,
            storage,
            page,
            cookie_base,
            cookies,
            storage_merges,
            conflicts,
            writing,
            present,
            still,
            carrying,
            turn,
            domains,
            origins,
        } = plan;
        let _carrying = carrying;
        let _turn = turn;
        if still.as_ref().is_some_and(|still| !still()) {
            return SiteDataCarry::default();
        }
        let profile = profile.as_str();
        let site = site.as_str();
        let (written_cookies, written_removed, written_storage, landed, same_site_kept, replaced) =
            if !writing {
                (0, 0, 0, HashSet::new(), 0, 0)
            } else if to == PageEngine::Webkit {
                let wanted: u64 = storage
                    .values()
                    .map(|c| (c.set.len() + c.remove.len()) as u64)
                    .sum();
                #[expect(
                    clippy::needless_collect,
                    reason = "the keys are taken before storage is handed to the WebKit write"
                )]
                let keys: Vec<String> = storage.keys().cloned().collect();
                match self
                    .write_webkit(
                        profile,
                        epoch,
                        put.clone(),
                        drop.clone(),
                        storage.clone(),
                        still.clone(),
                    )
                    .await
                {
                    Some(w) => (
                        w.cookies,
                        w.removed,
                        w.storage,
                        if w.storage >= wanted {
                            keys.into_iter().collect()
                        } else {
                            HashSet::new()
                        },
                        0,
                        0,
                    ),
                    None => {
                        telemetry::note_site_data_skip(SiteDataSkip::Failure);
                        return SiteDataCarry::default();
                    }
                }
            } else {
                match self
                    .write_chromium(
                        profile,
                        epoch,
                        page,
                        put.clone(),
                        drop.clone(),
                        storage.clone(),
                        present,
                        still.clone(),
                    )
                    .await
                {
                    Some(w) => w,
                    None => {
                        telemetry::note_site_data_skip(SiteDataSkip::Failure);
                        return SiteDataCarry::default();
                    }
                }
            };
        if writing {
            note_commit(profile, &domains, &origins);
        }
        if to == PageEngine::Chromium {
            telemetry::note_site_data_chromium_writes(SiteDataChromiumWrites {
                same_site_kept,
                replaced,
                no_webkit_record: if webkit_time_recorded(data_dir.as_deref(), profile, site) {
                    0
                } else {
                    written_cookies + written_removed
                },
            });
        }
        let cookies_landed =
            written_cookies >= put.len() as u64 && written_removed >= drop.len() as u64;
        let moved: Vec<String> = cookies
            .put
            .iter()
            .chain(cookies.drop.iter())
            .map(|(k, _)| k.clone())
            .collect();
        let carry = SiteDataCarry {
            cookies: written_cookies,
            removed: written_removed,
            storage: written_storage,
            conflicts,
        };
        if clear_epoch(profile) != epoch {
            std::mem::drop(claim);
            ardia_telemetry::counts::count("site_data_carries_dropped_by_clear");
            return carry;
        }
        with_ledger(data_dir.as_deref(), |ledger| {
            let p = ledger.entry(profile.to_owned()).or_default();
            for key in cookie_base.keys() {
                p.cookies.remove(key);
            }
            p.cookies.extend(settled_base(
                &cookie_base,
                &cookies.base,
                &moved,
                cookies_landed,
            ));
            for (o, before, merged) in &storage_merges {
                let keys: Vec<String> = merged
                    .put
                    .iter()
                    .map(|(k, _)| k.clone())
                    .chain(merged.drop.iter().map(|(k, _)| k.clone()))
                    .collect();
                let landed_here = !storage.contains_key(o) || landed.contains(o);
                p.storage.insert(
                    o.clone(),
                    settled_base(before, &merged.base, &keys, landed_here),
                );
            }
            if cookies_landed && storage.keys().all(|o| landed.contains(o)) {
                site_entry(ledger, profile, site).carried.set(to, now_ms());
            }
            if let Some(p) = ledger.get_mut(profile) {
                cap_bases(p);
            }
        });
        std::mem::drop(claim);
        if writing {
            save_now();
        } else {
            save_soon();
        }
        telemetry::note_site_data_carry(to, carry);
        carry
    }

    pub fn carry_for_tab(
        self: &Arc<Self>,
        tab: &TabId,
        url: &str,
        to: PageEngine,
        still: Option<StillWanted>,
    ) -> LocalBoxFuture<'static, u64> {
        let state = self.store().snapshot();
        let Some(listed) = state.tab(tab.as_str()) else {
            return futures::future::ready(0).boxed_local();
        };
        let Some(origin) = web_origin(url).filter(|_| !listed.is_incognito()) else {
            return futures::future::ready(0).boxed_local();
        };
        let profile = self.engine_profile_name(&listed.profile_id);
        let host = host_of_origin(&origin);
        let learn = self.learn_domains(vec![host.clone()]);
        let me = Arc::clone(self);
        async move {
            learn.await;
            let site = site_of_host(&host);
            if site.is_empty() {
                return 0;
            }
            me.carry_site_while(profile, site, to, Some(origin), still)
                .await
                .cookies
        }
        .boxed_local()
    }

    pub fn carry_sign_in(
        self: &Arc<Self>,
        tab: &TabId,
        url: &str,
        to: PageEngine,
        still: Option<StillWanted>,
    ) -> LocalBoxFuture<'static, u64> {
        let work = self.carry_for_tab(tab, url, to, still);
        async move {
            let count = with_deadline(work, CARRY_DEADLINE, 0).await;
            telemetry::note_cookies_carried(to, count);
            count
        }
        .boxed_local()
    }

    pub fn carry_recent_sites(self: &Arc<Self>, to: PageEngine) -> LocalBoxFuture<'static, ()> {
        let from = other(to);
        let data_dir = self.config().data_dir.clone();
        let mut jobs: Vec<(String, String, f64)> = with_ledger(data_dir.as_deref(), |ledger| {
            ledger
                .iter()
                .flat_map(|(profile, p)| {
                    p.sites.iter().filter_map(move |(site, entry)| {
                        let at = entry.at.get(from).unwrap_or(0.0);
                        (needs_carry(Some(entry), to, false) && at > 0.0)
                            .then(|| (profile.clone(), site.clone(), at))
                    })
                })
                .collect()
        });
        jobs.sort_by(|a, b| b.2.total_cmp(&a.2));
        jobs.truncate(RECENT_LIMIT);
        let me = Arc::clone(self);
        let work = async move {
            for (profile, site, _) in jobs {
                me.carry_site(profile, site, to, None).await;
            }
        };
        with_deadline(work, CARRY_DEADLINE, ()).boxed_local()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_site_data_turns_away_carries_read_before_it() {
        let profile = "clear-coordination";
        with_ledger(None, |ledger| {
            ledger
                .entry(profile.to_owned())
                .or_default()
                .cookies
                .insert("a.com|/|sid".into(), "print".into());
        });
        let before = clear_epoch(profile);
        let running = claim_write(profile, before).expect("a carry before any clear writes");
        let mut settled = begin_site_data_clear(profile);
        assert!((&mut settled).now_or_never().is_none());
        assert!(claim_write(profile, before).is_none());
        assert!(claim_write(profile, clear_epoch(profile)).is_none());
        drop(running);
        futures::executor::block_on(settled);
        end_site_data_clear(None, profile, true, false);
        assert!(claim_write(profile, before).is_none());
        assert!(with_ledger(None, |ledger| ledger[profile]
            .cookies
            .is_empty()));
        let after = clear_epoch(profile);
        assert!(after > before);
        assert!(claim_write(profile, after).is_some());
        assert_eq!(writes_in_flight(profile), 0);
    }

    #[test]
    fn webkit_cookies_reach_chromium_only_through_the_secret_call() {
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(
                    ardia_state::persistence::session::LoadOptions::default(),
                ),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch("secret-cookies"),
        ));
        let mock = Arc::new(ardia_engine::MockBrowserEngine::started());
        mock.set_service_handler("ac_cookies_import", |_, args| {
            let sent = args["cookies"].as_array().map_or(0, Vec::len) as u64;
            Ok(json!({ "imported": sent, "replaced": 0 }))
        });
        let engine: Arc<dyn ardia_engine::BrowserEngine> = mock.clone();
        let app = AppCoordinator::new(store, engine, crate::CoordinatorConfig::default());
        app.start();
        app.pump();
        let profile = app
            .store()
            .snapshot()
            .profiles
            .values()
            .next()
            .map(|p| p.engine_profile())
            .expect("a profile");
        let carried = futures::executor::block_on(
            app.export_webkit_cookies(&profile, vec![cookie("sid", "hunter2-cookie")]),
        );
        assert_eq!(carried, 1);
        let calls = mock.calls();
        let imports: Vec<&ardia_engine::mock::MockCall> = calls
            .iter()
            .filter(|call| {
                matches!(call, ardia_engine::mock::MockCall::Service { name, .. } if name == "ac_cookies_import")
            })
            .collect();
        assert_eq!(imports.len(), 1);
        assert!(matches!(
            imports[0],
            ardia_engine::mock::MockCall::Service { args, .. } if args == &json!("<secret>")
        ));
        assert!(!format!("{calls:?}").contains("hunter2-cookie"));
        assert!(
            ardia_engine::ServiceName::new("ac_cookies_import")
                .unwrap()
                .is_secret()
        );
    }

    #[test]
    fn cookies_webkit_hands_back_count_the_ones_that_kept_chromiums_same_site() {
        let _started = crate::telemetry::test_client::start(true);
        crate::webkit::telemetry::set_allowed(true);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(
                    ardia_state::persistence::session::LoadOptions::default(),
                ),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch("same-site-kept-export"),
        ));
        let mock = Arc::new(ardia_engine::MockBrowserEngine::started());
        mock.set_service_handler("ac_cookies_import", |_, _| {
            Ok(json!({ "imported": 1, "replaced": 2, "sameSiteKept": 3 }))
        });
        let engine: Arc<dyn ardia_engine::BrowserEngine> = mock;
        let app = AppCoordinator::new(store, engine, crate::CoordinatorConfig::default());
        app.start();
        app.pump();
        let profile = app
            .store()
            .snapshot()
            .profiles
            .values()
            .next()
            .map(|p| p.engine_profile())
            .expect("a profile");
        let _ = take();
        let carried = futures::executor::block_on(app.export_webkit_cookies(
            &profile,
            vec![cookie("a", "1"), cookie("b", "2"), cookie("c", "3")],
        ));
        assert_eq!(carried, 3);
        let counts = take();
        crate::webkit::telemetry::set_allowed(false);
        assert_eq!(counts["webkit_cookies_replaced"], 2);
        assert_eq!(counts["webkit_cookies_same_site_kept"], 2);
    }

    #[test]
    fn a_clear_reports_failure_when_a_carry_write_is_still_running() {
        let profile = "clear-still-writing";
        let epoch = clear_epoch(profile);
        let running = claim_write(profile, epoch).expect("a carry claims its write");
        let began = Instant::now();
        let drained = futures::executor::block_on(begin_site_data_clear(profile));
        assert!(
            !drained,
            "the clear can't say it finished while a write still runs"
        );
        assert!(began.elapsed() >= CLEAR_WAIT);
        assert!(!write_allowed(profile, epoch));
        drop(running);
        end_site_data_clear(None, profile, false, false);
        assert!(!write_allowed(profile, epoch));
        assert!(write_allowed(profile, clear_epoch(profile)));
        let settled = futures::executor::block_on(begin_site_data_clear(profile));
        assert!(settled, "a clear with nothing writing finishes");
        end_site_data_clear(None, profile, false, false);
    }

    #[test]
    fn a_clear_begun_with_sharing_off_never_counts_its_wait_after_sharing_turns_on() {
        let started = crate::telemetry::test_client::start(false);
        crate::webkit::telemetry::set_allowed(true);
        let profile = "clear-consent";
        let epoch = clear_epoch(profile);
        let running = claim_write(profile, epoch).expect("a carry claims its write");
        let waiting = begin_site_data_clear(profile);
        started
            .client
            .set_sharing(true, ardia_telemetry::SharingSource::Settings, None);
        let on = ardia_telemetry::consent_now();
        assert!(on.is_some());
        assert!(!futures::executor::block_on(waiting));
        let fields = crate::webkit::telemetry::take_for(on.as_ref());
        drop(running);
        end_site_data_clear(None, profile, false, false);
        crate::webkit::telemetry::set_allowed(false);
        assert_eq!(
            fields
                .get("site_data_clear_wait_timeouts")
                .and_then(serde_json::Value::as_u64),
            Some(0),
            "a clear begun with sharing off was counted after it turned on"
        );
    }

    fn carry_app(
        launch: &str,
    ) -> (
        Arc<AppCoordinator>,
        Arc<ardia_engine::MockBrowserEngine>,
        String,
        EngineTabId,
    ) {
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(
                    ardia_state::persistence::session::LoadOptions::default(),
                ),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch(launch),
        ));
        let mock = Arc::new(ardia_engine::MockBrowserEngine::started());
        let engine: Arc<dyn ardia_engine::BrowserEngine> = mock.clone();
        let app = AppCoordinator::new(store, engine, crate::CoordinatorConfig::default());
        app.start();
        let own_profile = app
            .dispatch_action(ardia_state::Action::CreateProfile {
                name: format!("carry {launch}"),
                color: None,
                icon: None,
            })
            .expect("a profile of this test's own")
            .profile
            .expect("its id");
        let window = app
            .dispatch_action(ardia_state::Action::OpenWindow {
                kind: ardia_state::windows::WindowKind::Main,
                profile: Some(own_profile),
                url: None,
                frame: None,
            })
            .expect("a window in it")
            .window
            .expect("its id");
        let tab = app
            .dispatch_action(ardia_state::Action::NewTab {
                window,
                tab: ardia_state::actions::NewTab {
                    url: Some("https://app.test/home".into()),
                    ..ardia_state::actions::NewTab::default()
                },
            })
            .expect("a new tab")
            .tab
            .expect("its id");
        app.pump();
        let page = app.engine_tab(&tab).expect("a live Chromium page");
        let state = app.store().snapshot();
        let profile = state.engine_profile(&state.tab(tab.as_str()).expect("listed").profile_id);
        assert!(
            !profile.is_empty(),
            "a carry test keeps its clears and writes off the default profile other tests clear"
        );
        (app, mock, profile, page)
    }

    fn signed_in(name: &str, value: &str, same_site: Option<&str>, secure: bool) -> PageCookie {
        PageCookie {
            name: name.into(),
            value: value.into(),
            domain: "app.test".into(),
            path: "/".into(),
            expires: now_ms() / 1000.0 + 30.0 * 86_400.0,
            secure,
            same_site: same_site.map(str::to_owned),
            ..PageCookie::default()
        }
    }

    fn carry_back(
        app: &Arc<AppCoordinator>,
        profile: &str,
        page: EngineTabId,
        chromium: Vec<PageCookie>,
        webkit: Vec<PageCookie>,
        site: &str,
        webkit_recorded: bool,
    ) -> impl Future<Output = SiteDataCarry> + use<> {
        carry_back_while(
            app,
            profile,
            page,
            chromium,
            webkit,
            site,
            webkit_recorded,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn carry_back_while(
        app: &Arc<AppCoordinator>,
        profile: &str,
        page: EngineTabId,
        chromium: Vec<PageCookie>,
        webkit: Vec<PageCookie>,
        site: &str,
        webkit_recorded: bool,
        still: Option<StillWanted>,
    ) -> impl Future<Output = SiteDataCarry> + use<> {
        let now = now_ms() / 1000.0;
        let cookies = merge_into(
            &cookie_map(&webkit, now),
            &cookie_map(&chromium, now),
            &Base::new(),
            cookie_fingerprint,
            true,
            false,
        );
        let epoch = clear_epoch(profile);
        let claim = claim_write(profile, epoch).expect("no clear is running");
        let plan = CarryWrite {
            profile: profile.to_owned(),
            site: site.to_owned(),
            to: PageEngine::Chromium,
            epoch,
            data_dir: None,
            put: cookies.put.iter().map(|(_, c)| c.clone()).collect(),
            drop: Vec::new(),
            storage: BTreeMap::new(),
            page: Some(page),
            cookie_base: Base::new(),
            cookies,
            storage_merges: Vec::new(),
            conflicts: 0,
            writing: true,
            present: chromium,
            still,
            carrying: None,
            turn: None,
            domains: vec![site.to_owned()],
            origins: Vec::new(),
        };
        if webkit_recorded {
            with_ledger(None, |ledger| {
                touch(ledger, profile, site, PageEngine::Webkit, now_ms(), None)
            });
        }
        Arc::clone(app).write_carry(plan, claim)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_plan(
        app: &Arc<AppCoordinator>,
        profile: &str,
        page: EngineTabId,
        site: &str,
        put: Vec<PageCookie>,
        drop: Vec<PageCookie>,
        carrying: Option<Rc<CarryClaim>>,
    ) -> impl Future<Output = SiteDataCarry> + use<> {
        write_plan_with(
            app,
            profile,
            page,
            site,
            put,
            drop,
            carrying,
            BTreeMap::new(),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn write_plan_with(
        app: &Arc<AppCoordinator>,
        profile: &str,
        page: EngineTabId,
        site: &str,
        put: Vec<PageCookie>,
        drop: Vec<PageCookie>,
        carrying: Option<Rc<CarryClaim>>,
        storage: BTreeMap<String, StorageChange>,
        still: Option<StillWanted>,
    ) -> impl Future<Output = SiteDataCarry> + use<> {
        let keyed = |cookies: &[PageCookie]| -> Vec<(String, PageCookie)> {
            cookies.iter().map(|c| (cookie_key(c), c.clone())).collect()
        };
        let base: Base = put
            .iter()
            .map(|c| (cookie_key(c), cookie_fingerprint(c)))
            .collect();
        let cookies = Merged {
            put: keyed(&put),
            drop: keyed(&drop),
            base,
            conflicts: 0,
            held: 0,
        };
        let epoch = clear_epoch(profile);
        let claim = claim_write(profile, epoch).expect("no clear is running");
        let plan = CarryWrite {
            profile: profile.to_owned(),
            site: site.to_owned(),
            to: PageEngine::Chromium,
            epoch,
            data_dir: None,
            put,
            drop,
            storage,
            page: Some(page),
            cookie_base: Base::new(),
            cookies,
            storage_merges: Vec::new(),
            conflicts: 0,
            writing: true,
            present: Vec::new(),
            still,
            carrying,
            turn: None,
            domains: vec![site.to_owned()],
            origins: Vec::new(),
        };
        Arc::clone(app).write_carry(plan, claim)
    }

    fn chromium_accepts(mock: &ardia_engine::MockBrowserEngine, refused: &'static [&'static str]) {
        mock.set_devtools_handler("Network.setCookie", move |_, params| {
            let name = params["name"].as_str().unwrap_or_default();
            Ok(json!({ "success": !refused.contains(&name) }))
        });
    }

    fn sent_same_sites(
        mock: &ardia_engine::MockBrowserEngine,
    ) -> BTreeMap<String, (String, Option<String>)> {
        mock.calls()
            .iter()
            .filter_map(|call| match call {
                ardia_engine::mock::MockCall::DevTools(_, method, Some(c))
                    if method == "Network.setCookie" =>
                {
                    Some((
                        c["name"].as_str().unwrap_or_default().to_owned(),
                        (
                            c["value"].as_str().unwrap_or_default().to_owned(),
                            c["sameSite"].as_str().map(str::to_owned),
                        ),
                    ))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_cookie_carried_back_into_chromium_keeps_the_same_site_webkit_cannot_tell_apart() {
        let _started = crate::telemetry::test_client::start_isolated(true);
        crate::webkit::telemetry::set_allowed(true);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let (app, mock, profile, page) = carry_app("same-site-kept");
        chromium_accepts(&mock, &[]);
        let chromium = vec![
            signed_in("__Secure-3PSID", "c1", Some("None"), true),
            signed_in("lax_default", "c1", None, true),
            signed_in("explicit_lax", "c1", Some("Lax"), true),
            signed_in("now_strict", "c1", Some("Lax"), true),
            signed_in("now_lax", "c1", Some("None"), true),
            signed_in("now_insecure", "c1", Some("None"), true),
        ];
        let webkit = vec![
            signed_in("__Secure-3PSID", "w2", None, true),
            signed_in("lax_default", "w2", Some("Lax"), true),
            signed_in("explicit_lax", "w2", Some("Lax"), true),
            signed_in("now_strict", "w2", Some("Strict"), true),
            signed_in("now_lax", "w2", Some("Lax"), true),
            signed_in("now_insecure", "w2", None, false),
        ];
        let _ = take();
        let carry = futures::executor::block_on(carry_back(
            &app,
            &profile,
            page,
            chromium,
            webkit,
            "kept.test",
            false,
        ));
        assert_eq!(carry.cookies, 6);
        let sent = sent_same_sites(&mock);
        let expect =
            |value: &str, same_site: Option<&str>| (value.to_owned(), same_site.map(str::to_owned));
        assert_eq!(sent["__Secure-3PSID"], expect("w2", Some("None")));
        assert_eq!(sent["lax_default"], expect("w2", None));
        assert_eq!(sent["explicit_lax"], expect("w2", Some("Lax")));
        assert_eq!(sent["now_strict"], expect("w2", Some("Strict")));
        assert_eq!(sent["now_lax"], expect("w2", Some("Lax")));
        assert_eq!(sent["now_insecure"], expect("w2", None));
        let counts = take();
        assert_eq!(counts["site_data_same_site_kept"], 2);
        assert_eq!(counts["site_data_chromium_values_replaced"], 6);
        assert_eq!(counts["site_data_chromium_writes_no_webkit_record"], 6);
        crate::webkit::telemetry::set_allowed(false);
    }

    #[test]
    fn same_site_and_replaced_counts_need_chromium_to_accept_every_cookie() {
        let _started = crate::telemetry::test_client::start_isolated(true);
        crate::webkit::telemetry::set_allowed(true);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let (app, mock, profile, page) = carry_app("same-site-refused");
        let chromium = vec![signed_in("sid", "c1", Some("None"), true)];
        let webkit = vec![
            signed_in("sid", "w2", None, true),
            PageCookie {
                session: true,
                ..signed_in("fresh", "new", None, true)
            },
        ];
        chromium_accepts(&mock, &["fresh"]);
        let _ = take();
        let carry = futures::executor::block_on(carry_back(
            &app,
            &profile,
            page,
            chromium.clone(),
            webkit.clone(),
            "refused.test",
            false,
        ));
        assert_eq!(
            carry.cookies, 1,
            "only the cookie Chromium stored counts as carried"
        );
        let counts = take();
        assert_eq!(counts["site_data_same_site_kept"], 0);
        assert_eq!(counts["site_data_chromium_values_replaced"], 0);
        assert_eq!(counts["site_data_chromium_writes_no_webkit_record"], 1);
        let carried = with_ledger(None, |ledger| {
            ledger
                .get(&profile)
                .and_then(|p| p.sites.get("refused.test"))
                .and_then(|entry| entry.carried.get(PageEngine::Chromium))
        });
        assert_eq!(
            carried, None,
            "a carry Chromium refused part of isn't marked done"
        );
        chromium_accepts(&mock, &[]);
        let carry = futures::executor::block_on(carry_back(
            &app,
            &profile,
            page,
            chromium,
            webkit,
            "recorded.test",
            true,
        ));
        assert_eq!(carry.cookies, 2);
        let counts = take();
        assert_eq!(counts["site_data_same_site_kept"], 1);
        assert_eq!(counts["site_data_chromium_values_replaced"], 1);
        assert_eq!(
            counts["site_data_chromium_writes_no_webkit_record"], 0,
            "a site with WebKit time recorded"
        );
        crate::webkit::telemetry::set_allowed(false);
    }

    #[test]
    fn a_partitioned_chromium_cookie_never_lends_its_same_site_to_an_unpartitioned_one() {
        let carried = PageCookie {
            same_site: None,
            ..signed_in("sid", "w2", None, true)
        };
        let partitioned = PageCookie {
            partition_key: Some(json!({ "topLevelSite": "https://top.test" })),
            ..signed_in("sid", "p1", Some("None"), true)
        };
        let _started = crate::telemetry::test_client::start_isolated(true);
        crate::webkit::telemetry::set_allowed(true);
        let (app, mock, profile, page) = carry_app("same-site-partitioned");
        chromium_accepts(&mock, &[]);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let _ = take();
        futures::executor::block_on(carry_back(
            &app,
            &profile,
            page,
            vec![partitioned],
            vec![carried],
            "partitioned.test",
            false,
        ));
        assert_eq!(sent_same_sites(&mock)["sid"], ("w2".to_owned(), None));
        let counts = take();
        assert_eq!(counts["site_data_same_site_kept"], 0);
        assert_eq!(counts["site_data_chromium_values_replaced"], 0);
        crate::webkit::telemetry::set_allowed(false);
    }

    #[test]
    fn an_opaque_partition_never_lends_its_same_site_to_an_unpartitioned_cookie() {
        let _started = crate::telemetry::test_client::start_isolated(true);
        crate::webkit::telemetry::set_allowed(true);
        let (app, mock, profile, page) = carry_app("same-site-opaque");
        chromium_accepts(&mock, &[]);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let opaque = PageCookie {
            partition_key_opaque: Some(true),
            ..signed_in("sid", "p1", Some("None"), true)
        };
        let _ = take();
        futures::executor::block_on(carry_back(
            &app,
            &profile,
            page,
            vec![opaque],
            vec![signed_in("sid", "w2", None, true)],
            "opaque.test",
            false,
        ));
        assert_eq!(sent_same_sites(&mock)["sid"], ("w2".to_owned(), None));
        let counts = take();
        assert_eq!(counts["site_data_same_site_kept"], 0);
        assert_eq!(counts["site_data_chromium_values_replaced"], 0);
        crate::webkit::telemetry::set_allowed(false);
    }

    #[test]
    fn every_cookie_of_a_carry_goes_to_chromium_at_once() {
        let (app, mock, profile, page) = carry_app("same-site-together");
        chromium_accepts(&mock, &[]);
        mock.gate().hold(|kind| {
            matches!(kind, ardia_engine::mock_gate::HeldKind::DevTools { method, .. } if method == "Network.setCookie")
        });
        let mut writing = Box::pin(carry_back(
            &app,
            &profile,
            page,
            Vec::new(),
            vec![
                signed_in("a", "1", None, true),
                signed_in("b", "2", None, true),
                signed_in("c", "3", None, true),
            ],
            "together.test",
            false,
        ));
        assert!((&mut writing).now_or_never().is_none());
        assert_eq!(
            mock.gate().held().len(),
            3,
            "one slow cookie doesn't hold back the others"
        );
        mock.gate().stop_holding();
        mock.gate().release_all();
        assert_eq!(futures::executor::block_on(writing).cookies, 3);
    }

    #[test]
    fn a_carry_whose_move_went_stale_writes_nothing() {
        let (app, mock, profile, page) = carry_app("same-site-stale");
        chromium_accepts(&mock, &[]);
        let stale: StillWanted = Rc::new(|| false);
        let carry = futures::executor::block_on(carry_back_while(
            &app,
            &profile,
            page,
            Vec::new(),
            vec![signed_in("sid", "w2", None, true)],
            "stale-write.test",
            false,
            Some(stale),
        ));
        assert_eq!(carry, SiteDataCarry::default());
        assert!(
            sent_same_sites(&mock).is_empty(),
            "nothing reaches Chromium once the hold or close made the move stale"
        );
    }

    #[test]
    fn sets_and_removals_go_to_chromium_in_one_submission() {
        let (app, mock, profile, page) = carry_app("carry-one-submission");
        chromium_accepts(&mock, &[]);
        mock.gate().hold(|kind| {
            matches!(kind, ardia_engine::mock_gate::HeldKind::DevTools { method, .. }
                if method == "Network.setCookie" || method == "Network.deleteCookies")
        });
        let mut writing = Box::pin(write_plan(
            &app,
            &profile,
            page,
            "one-submission.test",
            vec![signed_in("set-me", "1", None, true)],
            vec![signed_in("drop-me", "1", None, true)],
            None,
        ));
        assert!((&mut writing).now_or_never().is_none());
        let methods: Vec<String> = mock
            .gate()
            .held()
            .into_iter()
            .map(|held| held.kind.label())
            .collect();
        assert!(
            methods.iter().any(|m| m.starts_with("Network.setCookie"))
                && methods
                    .iter()
                    .any(|m| m.starts_with("Network.deleteCookies")),
            "a removal never waits behind the sets: {methods:?}"
        );
        mock.gate().stop_holding();
        mock.gate().release_all();
        let carry = futures::executor::block_on(writing);
        assert_eq!((carry.cookies, carry.removed), (1, 1));
    }

    #[test]
    fn carries_of_one_profile_commit_one_at_a_time_and_skip_a_waiter_that_left() {
        let profile = "lane-turns";
        let first = futures::executor::block_on(enter_commit_lane(profile));
        let mut left = enter_commit_lane(profile);
        assert!(
            (&mut left).now_or_never().is_none(),
            "the second waits its turn"
        );
        let mut next = enter_commit_lane(profile);
        assert!((&mut next).now_or_never().is_none());
        drop(left);
        drop(first);
        let turn = (&mut next)
            .now_or_never()
            .expect("a waiter that left doesn't hold up the one behind it");
        let mut other = enter_commit_lane("lane-other-profile");
        assert!(
            (&mut other).now_or_never().is_some(),
            "another profile's commits don't wait"
        );
        let mut after = enter_commit_lane(profile);
        assert!((&mut after).now_or_never().is_none());
        drop(turn);
        assert!((&mut after).now_or_never().is_some());
    }

    #[test]
    fn a_turn_granted_to_a_waiter_that_then_left_passes_on() {
        let profile = "lane-granted";
        let first = futures::executor::block_on(enter_commit_lane(profile));
        let mut granted = enter_commit_lane(profile);
        assert!((&mut granted).now_or_never().is_none());
        let mut behind = enter_commit_lane(profile);
        assert!((&mut behind).now_or_never().is_none());
        drop(first);
        drop(granted);
        assert!(
            (&mut behind).now_or_never().is_some(),
            "the turn the leaving waiter was handed reaches the next one"
        );
    }

    #[test]
    fn a_carry_reads_again_when_an_overlapping_commit_landed_after_its_read() {
        let profile = "lane-commits";
        let seen = commit_count(profile);
        assert!(!committed_since(profile, seen, &["a.example".into()], &[]));
        note_commit(profile, &["a.example".into()], &[]);
        assert!(committed_since(
            profile,
            seen,
            &["login.a.example".into()],
            &[]
        ));
        assert!(!committed_since(profile, seen, &["b.example".into()], &[]));
        note_commit(profile, &[], &["https://c.example".into()]);
        assert!(committed_since(
            profile,
            seen,
            &[],
            &["https://c.example".into()]
        ));
        let now = commit_count(profile);
        for i in 0..(MAX_RECENT_COMMITS + 1) {
            note_commit(profile, &[format!("z{i}.example")], &[]);
        }
        assert!(
            committed_since(profile, now, &["b.example".into()], &[]),
            "a log that dropped commits since the read can't rule out an overlap"
        );
    }

    #[test]
    fn a_move_gone_stale_before_the_storage_writes_keeps_the_cookies_it_already_carried() {
        let (app, mock, profile, page) = carry_app("stale-before-storage");
        chromium_accepts(&mock, &[]);
        mock.set_service_handler("ac_local_storage_write", |_, _| Ok(json!({ "written": 1 })));
        let asked = Rc::new(std::cell::Cell::new(0u32));
        let counted = Rc::clone(&asked);
        let still: StillWanted = Rc::new(move || {
            counted.set(counted.get() + 1);
            counted.get() <= 2
        });
        let mut storage = BTreeMap::new();
        storage.insert(
            "https://storage.test".to_owned(),
            StorageChange {
                set: vec![("k".into(), "v".into())],
                remove: Vec::new(),
            },
        );
        let carry = futures::executor::block_on(write_plan_with(
            &app,
            &profile,
            page,
            "storage.test",
            vec![signed_in("written-first", "1", None, true)],
            Vec::new(),
            None,
            storage,
            Some(still),
        ));
        assert!(asked.get() >= 3, "the storage loop checked the move again");
        assert_eq!(
            (carry.cookies, carry.storage),
            (1, 0),
            "the cookies already in Chromium stay on the receipt; the storage stops"
        );
    }

    fn two_origins_of_one_site() -> BTreeMap<String, StorageChange> {
        let mut storage = BTreeMap::new();
        for origin in ["https://app.example.com", "https://login.example.com"] {
            storage.insert(
                origin.to_owned(),
                StorageChange {
                    set: vec![("k".into(), "v".into())],
                    remove: Vec::new(),
                },
            );
        }
        storage
    }

    fn storage_writes(mock: &ardia_engine::MockBrowserEngine) -> usize {
        mock.calls()
            .iter()
            .filter(|call| {
                matches!(call, ardia_engine::mock::MockCall::Service { name, .. } if name == "ac_local_storage_write")
            })
            .count()
    }

    #[test]
    fn clearing_a_site_turns_away_a_carry_planned_before_it() {
        let (app, mock, profile, page) = carry_app("site-clear-fence");
        chromium_accepts(&mock, &[]);
        mock.set_service_handler("ac_local_storage_write", |_, _| Ok(json!({ "written": 1 })));
        mock.set_service_handler("ac_site_data_clear", |_, _| {
            Ok(json!({ "cookies": 0, "storage": true }))
        });
        let carry = write_plan_with(
            &app,
            &profile,
            page,
            "example.com",
            Vec::new(),
            Vec::new(),
            None,
            two_origins_of_one_site(),
            None,
        );
        let engine: Arc<dyn ardia_engine::BrowserEngine> = mock.clone();
        let dir = app.profile_dir_of(&profile).expect("the profile's folder");
        let clear = clear_one_site(engine, dir, profile.clone(), "https://example.com".into());
        let carried = futures::executor::block_on(carry);
        assert_eq!(
            (storage_writes(&mock), carried.storage),
            (0, 0),
            "neither origin of the cleared site is written once the clear has begun"
        );
        futures::executor::block_on(clear).expect("the clear answers");
        assert!(
            write_allowed(&profile, clear_epoch(&profile)),
            "carries planned after the clear write again"
        );
    }

    #[test]
    fn a_write_the_engine_stopped_for_a_clear_ends_the_carry() {
        let (app, mock, profile, page) = carry_app("engine-stopped-write");
        chromium_accepts(&mock, &[]);
        mock.set_service_handler("ac_local_storage_write", |_, _| {
            Ok(json!({ "written": 0, "stoppedByClear": true }))
        });
        let carried = futures::executor::block_on(write_plan_with(
            &app,
            &profile,
            page,
            "example.com",
            Vec::new(),
            Vec::new(),
            None,
            two_origins_of_one_site(),
            None,
        ));
        assert_eq!(
            (storage_writes(&mock), carried.storage),
            (1, 0),
            "the second origin isn't written after the engine said a clear stopped the first"
        );
    }

    #[test]
    fn a_carry_that_writes_records_its_commit() {
        let (app, mock, profile, page) = carry_app("lane-records");
        chromium_accepts(&mock, &[]);
        let before = commit_count(&profile);
        futures::executor::block_on(write_plan(
            &app,
            &profile,
            page,
            "records.test",
            vec![signed_in("recorded", "1", None, true)],
            Vec::new(),
            None,
        ));
        assert!(commit_count(&profile) > before);
        assert!(committed_since(
            &profile,
            before,
            &["records.test".into()],
            &[]
        ));
    }

    #[test]
    fn a_carry_that_joins_another_gets_its_receipt() {
        let key = "p|joined.example|Webkit".to_owned();
        let (finish, finished) = futures::channel::oneshot::channel::<()>();
        let wanted: StillWanted = Rc::new(|| true);
        let running = claimed_carry(key.clone(), Some(wanted), move |_| async move {
            let _ = finished.await;
            SiteDataCarry {
                cookies: 5,
                ..SiteDataCarry::default()
            }
        });
        let mut joined = claimed_carry(key, None, |_| async { SiteDataCarry::default() });
        assert!((&mut joined).now_or_never().is_none());
        let _ = finish.send(());
        assert_eq!(futures::executor::block_on(running).cookies, 5);
        assert_eq!(
            futures::executor::block_on(joined).cookies,
            5,
            "the joiner reports what the carry it joined did"
        );
    }

    #[test]
    fn a_ledger_save_failure_counts_under_the_consent_it_was_asked_under() {
        let _started = crate::telemetry::test_client::start(true);
        crate::webkit::telemetry::set_allowed(true);
        let unwritable = std::env::temp_dir()
            .join(format!("ardia-no-such-dir-{}", std::process::id()))
            .join("missing")
            .join(DOC);
        let take = || crate::webkit::telemetry::take_for(ardia_telemetry::consent_now().as_ref());
        let failures = |counts: serde_json::Map<String, Value>| {
            counts["site_data_failures"].as_u64().unwrap_or(0)
        };
        let _ = take();
        write_ledger_file(&unwritable, "{}", None);
        let before_opt_in = failures(take());
        write_ledger_file(&unwritable, "{}", ardia_telemetry::consent_now());
        let after_opt_in = failures(take());
        crate::webkit::telemetry::set_allowed(false);
        assert_eq!(
            before_opt_in, 0,
            "a save asked for while sharing was off counts nothing once it's on"
        );
        assert_eq!(
            after_opt_in, 1,
            "a save asked for while sharing is on counts"
        );
    }

    #[test]
    fn a_clear_saves_its_ledger_under_the_consent_it_began_under() {
        let started = crate::telemetry::test_client::start(true);
        let sharing = |on: bool| {
            started
                .client
                .set_sharing(on, ardia_telemetry::SharingSource::Settings, None);
            let deadline = Instant::now() + Duration::from_secs(3);
            while ardia_telemetry::consent_now().is_some() != on {
                assert!(Instant::now() < deadline, "sharing never changed");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let (app, _mock, profile, _page) = carry_app("clear-consent");
        let profile_id = app
            .store()
            .snapshot()
            .profiles
            .values()
            .find(|p| p.engine_profile() == profile)
            .map(|p| p.id.clone())
            .expect("the tab's profile");
        let writing = claim_write(&profile, clear_epoch(&profile)).expect("a write starts");
        sharing(false);
        let mut cleared = app.clear_browsing_data_for(
            profile_id,
            ardia_ui::host::ClearBrowsingData {
                history: false,
                site_data: true,
                since: None,
                started_at: 0,
            },
        );
        app.pump();
        app.poll_parked();
        sharing(true);
        SAVES_ASKED.with(|asked| asked.borrow_mut().clear());
        drop(writing);
        let deadline = Instant::now() + Duration::from_secs(5);
        while (&mut cleared).now_or_never().is_none() {
            assert!(Instant::now() < deadline, "the clear never finished");
            app.pump();
            app.poll_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        let asked = SAVES_ASKED.with(|asked| asked.borrow().clone());
        assert!(!asked.is_empty(), "the clear saved its ledger");
        assert!(
            asked.iter().all(Option::is_none),
            "the save was asked for under the clear's own consent, from before sharing turned on"
        );
    }

    #[test]
    fn a_carry_dropped_at_its_deadline_frees_its_key() {
        let key = "p|dropped.example|Webkit".to_owned();
        let carry = claimed_carry(key.clone(), None, |_| futures::future::pending());
        assert!(carry_under_way(&key));
        drop(carry);
        assert!(!carry_under_way(&key));
        let again = claimed_carry(key.clone(), None, |_| async { SiteDataCarry::default() });
        assert!(carry_under_way(&key));
        assert!(futures::executor::block_on(again) == SiteDataCarry::default());
        assert!(!carry_under_way(&key));
    }

    #[test]
    fn a_carry_cut_off_at_its_deadline_keeps_its_key_while_its_writer_runs() {
        let key = "p|writing.example|Chromium".to_owned();
        let writer: Rc<std::cell::RefCell<Option<Rc<CarryClaim>>>> = Rc::default();
        let held = Rc::clone(&writer);
        let carry = claimed_carry(key.clone(), None, move |carrying| {
            held.replace(Some(carrying));
            futures::future::pending()
        });
        drop(carry);
        assert!(
            carry_under_way(&key),
            "the writer still runs, so another carry of the same site waits for it"
        );
        writer.replace(None);
        assert!(!carry_under_way(&key));
    }

    #[test]
    fn a_fresh_carry_never_joins_one_whose_caller_has_gone_stale() {
        let key = "p|stale.example|Webkit".to_owned();
        let stale: StillWanted = Rc::new(|| false);
        let running = claimed_carry(key.clone(), Some(stale), |_| futures::future::pending());
        let fresh: StillWanted = Rc::new(|| true);
        let joined = claimed_carry(key.clone(), Some(fresh.clone()), |_| async {
            SiteDataCarry {
                cookies: 7,
                ..SiteDataCarry::default()
            }
        });
        assert_eq!(
            futures::executor::block_on(joined).cookies,
            7,
            "the live caller runs its own carry"
        );
        assert!(
            !carry_under_way(&key),
            "the newer carry's key is freed when it ends"
        );
        drop(running);
        let wanted = claimed_carry(key.clone(), Some(fresh), |_| futures::future::pending());
        assert_eq!(running_carry_wanted(&key), Some(true));
        let waits = claimed_carry(key.clone(), None, |_| async {
            SiteDataCarry {
                cookies: 9,
                ..SiteDataCarry::default()
            }
        });
        assert!(
            waits.now_or_never().is_none(),
            "a carry still wanted is joined, not run twice"
        );
        drop(wanted);
        assert!(!carry_under_way(&key));
    }

    fn cookie(name: &str, value: &str) -> PageCookie {
        PageCookie {
            name: name.into(),
            value: value.into(),
            domain: ".a.com".into(),
            path: "/".into(),
            session: true,
            ..PageCookie::default()
        }
    }

    #[test]
    fn fingerprints_match_the_old_hash() {
        assert_eq!(fingerprint_of(""), "1efc4f.ztntfp.0");
        assert_eq!(fingerprint_of("abc"), "gr5f8k.7aigaz.3");
        assert_eq!(fingerprint_of("h\u{e9}llo\u{1f600}"), "sgty4o.1w0v1v6.7");
        assert_ne!(fingerprint_of("abc"), fingerprint_of("abd"));
        let c = cookie("sid", "1");
        assert_eq!(cookie_key(&c), "sid\u{1}.a.com\u{1}/");
        assert!(cookie_fingerprint(&c).ends_with("|s"));
    }

    #[test]
    fn three_way_merge_follows_the_old_rules() {
        let a = cookie("a", "1");
        let b = cookie("b", "2");
        let source: BTreeMap<String, PageCookie> =
            [(cookie_key(&a), a.clone()), (cookie_key(&b), b.clone())].into();
        let dest: BTreeMap<String, PageCookie> = [(cookie_key(&b), b.clone())].into();
        let merged = merge_into(&source, &dest, &Base::new(), cookie_fingerprint, true, true);
        assert_eq!(merged.put.len(), 1);
        assert_eq!(merged.put[0].1.name, "a");
        assert_eq!(merged.base.len(), 2);
        let base: Base = [(cookie_key(&a), cookie_fingerprint(&a))].into();
        let gone = merge_into(&dest, &source, &base, cookie_fingerprint, true, false);
        assert_eq!(gone.held, 1);
        assert!(gone.drop.is_empty());
        let gone = merge_into(&dest, &source, &base, cookie_fingerprint, true, true);
        assert_eq!(gone.drop.len(), 1);
        let changed = cookie("a", "9");
        let mine: BTreeMap<String, PageCookie> = [(cookie_key(&changed), changed)].into();
        let theirs: BTreeMap<String, PageCookie> = [(cookie_key(&a), cookie("a", "7"))].into();
        let conflict = merge_into(&mine, &theirs, &base, cookie_fingerprint, false, true);
        assert_eq!(conflict.conflicts, 1);
        assert!(conflict.put.is_empty());
    }

    #[test]
    fn the_ledger_tracks_sites_and_round_trips() {
        let mut ledger = Ledger::new();
        assert!(touch(
            &mut ledger,
            "",
            "a.com",
            PageEngine::Chromium,
            10_000.0,
            Some("https://a.com")
        ));
        assert!(!touch(
            &mut ledger,
            "",
            "a.com",
            PageEngine::Chromium,
            11_000.0,
            None
        ));
        assert!(add_hop(&mut ledger, "", "a.com", "login.b.com"));
        let entry = ledger[""].sites["a.com"].clone();
        assert!(needs_carry(Some(&entry), PageEngine::Webkit, false));
        site_entry(&mut ledger, "", "a.com")
            .carried
            .set(PageEngine::Webkit, 20_000.0);
        let entry = ledger[""].sites["a.com"].clone();
        assert!(!needs_carry(Some(&entry), PageEngine::Webkit, false));
        assert!(needs_carry(Some(&entry), PageEngine::Webkit, true));
        ledger
            .get_mut("")
            .unwrap()
            .cookies
            .insert("x\u{1}a.com\u{1}/".into(), "f|s".into());
        let back = read_ledger(&ledger_json(&ledger));
        assert_eq!(back[""].sites["a.com"].hops, vec!["login.b.com"]);
        assert!(back[""].cookies.is_empty());
        assert!(source_is_newer(
            Some(&entry),
            PageEngine::Webkit,
            false,
            false
        ));
        assert!(!source_is_newer(
            Some(&entry),
            PageEngine::Chromium,
            false,
            false
        ));
        assert!(trusts_drops_from(PageEngine::Chromium, None, 0.0));
        assert!(!trusts_drops_from(
            PageEngine::Webkit,
            None,
            WEBKIT_PURGE_WINDOW_MS + 1.0
        ));
    }

    #[test]
    fn cookies_convert_for_chromium() {
        let mut c = cookie("sid", "v");
        c.domain = "a.com".into();
        c.secure = true;
        c.same_site = Some("None".into());
        let wire = chromium_cookie(&c);
        assert_eq!(wire["url"], "https://a.com/");
        assert_eq!(wire["sameSite"], "None");
        c.secure = false;
        assert!(chromium_cookie(&c).get("sameSite").is_none());
        let read = cookie_from_devtools(&json!({ "name": "n", "value": "v", "domain": ".x.com", "path": "/", "expires": -1, "session": true })).unwrap();
        assert!(read.session);
        assert!(covered_by(".x.com", &["x.com".into()]));
        assert!(!covered_by("evilx.com", &["x.com".into()]));
    }
}
