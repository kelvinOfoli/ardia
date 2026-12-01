use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{Map, Value, json};

pub const CHROME_SYSTEM_DIR: &str = "/Library/Google/Chrome/NativeMessagingHosts";
pub const HOSTS_DIR: &str = "NativeMessagingHosts";
pub const MANAGED_LIST: &str = ".ardia-managed.json";
pub const MANAGED_DIGESTS: &str = ".ardia-managed-digests.json";
pub const ACTIVATION_RESYNC_DELAY: Duration = Duration::from_secs(2);
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_COUNTED: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHost {
    pub name: String,
    pub description: String,
    pub path: String,
    pub origins: Vec<String>,
}

fn known(name: &str, description: &str, path: &str, ids: &[&str]) -> KnownHost {
    KnownHost {
        name: name.into(),
        description: description.into(),
        path: path.into(),
        origins: ids
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect(),
    }
}

pub fn known_hosts() -> Vec<KnownHost> {
    vec![
        known(
            "com.1password.1password",
            "1Password BrowserSupport",
            "/Applications/1Password.app/Contents/Library/LoginItems/1Password Browser Helper.app/Contents/MacOS/1Password-BrowserSupport",
            &[
                "hjlinigoblmkhjejkmbegnoaljkphmgo",
                "gejiddohjgogedgjnonbofjigllpkmbf",
                "khgocmkkpikpnmmkgmdnfckapcdkgfaf",
                "aeblfdkhhhdcdjpifhhbdiojplfjncoa",
                "dppgmdbiimibapkepcbdbmkaabgiofem",
            ],
        ),
        known(
            "com.8bit.bitwarden",
            "Bitwarden desktop <-> browser bridge",
            "/Applications/Bitwarden.app/Contents/MacOS/desktop_proxy",
            &[
                "nngceckbapebfimnlniiiahkandclblb",
                "hccnnhgbibccigepcmlgppchkpfdophk",
                "jbkfoedolllekgbhcbcoahefnbanhhlh",
                "ccnckbpmaceehanjmeomladnmlffdjgn",
            ],
        ),
        known(
            "org.keepassxc.keepassxc_browser",
            "KeePassXC integration with native messaging support",
            "/Applications/KeePassXC.app/Contents/MacOS/keepassxc-proxy",
            &[
                "pdffhmdngciaglkoonimfcmckehcpafo",
                "oboonakemofpalcgghocfoadofidjkkk",
            ],
        ),
        known(
            "me.proton.pass.nm",
            "Proton Pass host for native messaging with the desktop app",
            "/Applications/Proton Pass.app/Contents/Resources/assets/proton_pass_nm_host",
            &[
                "ghmbeldphafepmbegfdlkpapadhbakde",
                "hlaiofkbmjenhgeinjlmkafaipackfjh",
                "gcllgfdnfnllodcaambdaknbipemelie",
            ],
        ),
        known(
            "com.adguard.browser_extension_host.nm",
            "AdGuard Native message connector",
            "/Applications/Adguard.app/Contents/MacOS/adguard-nm",
            &[
                "fbohpolgemkbfphodcfgnpjcmedcjhpn",
                "hhaeiccdiaojoofohjiennalnphobkaf",
                "mkphddcgnalfkgjbklbepofehokofiek",
                "lcelghcpbepaoamjahfegdgocagfgpdi",
                "calilkfbhgibagenlbchfbiafnacldki",
            ],
        ),
    ]
}

pub const SYSTEM_REGISTERED: &[&str] = &["com.apple.passwordmanager"];

#[derive(Clone, Debug)]
pub struct Places {
    pub system_dir: PathBuf,
    pub known: Vec<KnownHost>,
    pub system_registered: Vec<String>,
}

impl Default for Places {
    fn default() -> Self {
        Places {
            system_dir: PathBuf::from(CHROME_SYSTEM_DIR),
            known: known_hosts(),
            system_registered: SYSTEM_REGISTERED.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub found: usize,
    pub registered: usize,
    pub kept_theirs: usize,
    pub missing: usize,
    pub unusable: usize,
}

impl Probe {
    pub fn props(&self) -> Map<String, Value> {
        let count = |n: usize| json!(n.min(MAX_COUNTED));
        Map::from_iter([
            ("native_messaging_hosts".to_owned(), count(self.found)),
            (
                "native_messaging_registered".to_owned(),
                count(self.registered),
            ),
            (
                "native_messaging_kept_theirs".to_owned(),
                count(self.kept_theirs),
            ),
            ("native_messaging_missing".to_owned(), count(self.missing)),
            ("native_messaging_unusable".to_owned(), count(self.unusable)),
        ])
    }
}

pub fn host_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

fn manifest_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

fn is_executable(path: &str) -> bool {
    let Ok(c_path) = std::ffi::CString::new(path) else {
        return false;
    };
    Path::new(path).is_file() && unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

pub fn is_usable(manifest: &Value, name: &str) -> bool {
    let Some(fields) = manifest.as_object() else {
        return false;
    };
    let path = fields.get("path").and_then(Value::as_str);
    fields.get("name").and_then(Value::as_str) == Some(name)
        && fields.get("type").and_then(Value::as_str) == Some("stdio")
        && fields.get("allowed_origins").is_some_and(Value::is_array)
        && path.is_some_and(|path| Path::new(path).is_absolute() && is_executable(path))
}

fn read_capped_with(path: &Path, follow: bool) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    options.custom_flags(if follow {
        libc::O_NONBLOCK
    } else {
        libc::O_NONBLOCK | libc::O_NOFOLLOW
    });
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_MANIFEST_BYTES).then_some(bytes)
}

fn read_capped(path: &Path) -> Option<Vec<u8>> {
    read_capped_with(path, true)
}

fn read_own(path: &Path) -> Option<Vec<u8>> {
    read_capped_with(path, false)
}

fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

type Digests = BTreeMap<String, BTreeSet<String>>;

fn read_digests(dir: &Path) -> Digests {
    let Some(doc) = read_own(&dir.join(MANAGED_DIGESTS))
        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
    else {
        return Digests::new();
    };
    doc.into_iter()
        .filter(|(name, _)| host_name_is_valid(name))
        .filter_map(|(name, value)| {
            let accepted: BTreeSet<String> = match value {
                Value::String(one) => BTreeSet::from([one]),
                Value::Array(many) => many
                    .into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                _ => return None,
            };
            (!accepted.is_empty()).then_some((name, accepted))
        })
        .collect()
}

fn save_digests(dir: &Path, digests: &Digests) -> bool {
    serde_json::to_vec(digests)
        .is_ok_and(|bytes| write_atomically(&dir.join(MANAGED_DIGESTS), &bytes))
}

fn private_folder(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let _ = std::fs::create_dir_all(dir);
    std::fs::symlink_metadata(dir)
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == unsafe { libc::geteuid() })
}

fn usable_system_manifest(system_dir: &Path, name: &str) -> Option<Vec<u8>> {
    let bytes = read_capped(&manifest_path(system_dir, name))?;
    let manifest: Value = serde_json::from_slice(&bytes).ok()?;
    is_usable(&manifest, name).then_some(bytes)
}

fn app_bundle_of(path: &str) -> Option<&str> {
    path.find(".app/").map(|at| &path[..at + 4])
}

pub fn built_in_manifest(host: &KnownHost) -> Value {
    json!({
        "name": host.name,
        "description": host.description,
        "path": host.path,
        "type": "stdio",
        "allowed_origins": host.origins,
    })
}

pub fn installed_hosts(places: &Places) -> (BTreeMap<String, Vec<u8>>, usize) {
    let mut hosts = BTreeMap::new();
    let mut unusable = 0;
    for host in &places.known {
        let built_in = built_in_manifest(host);
        if let Some(system) = usable_system_manifest(&places.system_dir, &host.name) {
            hosts.insert(host.name.clone(), system);
        } else if is_usable(&built_in, &host.name) {
            if let Ok(bytes) = serde_json::to_vec_pretty(&built_in) {
                hosts.insert(host.name.clone(), bytes);
            }
        } else if app_bundle_of(&host.path).is_some_and(|bundle| Path::new(bundle).exists()) {
            unusable += 1;
        }
    }
    for name in &places.system_registered {
        if let Some(system) = usable_system_manifest(&places.system_dir, name) {
            hosts.insert(name.clone(), system);
        }
    }
    (hosts, unusable)
}

fn read_managed(dir: &Path) -> BTreeSet<String> {
    read_own(&dir.join(MANAGED_LIST))
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|list| {
            list.as_array().map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|name| host_name_is_valid(name))
                    .map(str::to_owned)
                    .collect()
            })
        })
        .unwrap_or_default()
}

#[cfg(test)]
thread_local! {
    static FAILING_DIGEST_SAVES: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
    static FAILING_MANIFEST_CHANGES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn write_atomically(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(test)]
    if FAILING_MANIFEST_CHANGES.with(std::cell::Cell::get)
        && path
            .file_name()
            .is_some_and(|n| n != MANAGED_DIGESTS && n != MANAGED_LIST)
    {
        return false;
    }
    #[cfg(test)]
    if path.file_name().is_some_and(|n| n == MANAGED_DIGESTS)
        && FAILING_DIGEST_SAVES.with(|plan| {
            let mut plan = plan.borrow_mut();
            (!plan.is_empty()) && plan.remove(0)
        })
    {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let temp = path.with_file_name(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temp);
    let Ok(mut file) = created else {
        return false;
    };
    let written = file.write_all(bytes).is_ok() && std::fs::rename(&temp, path).is_ok();
    if !written {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

pub fn hosts_dir(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join(HOSTS_DIR)
}

fn remove_own(path: &Path) -> bool {
    #[cfg(test)]
    if FAILING_MANIFEST_CHANGES.with(std::cell::Cell::get) {
        return false;
    }
    std::fs::remove_file(path).is_ok() || std::fs::symlink_metadata(path).is_err()
}

fn current_digests(path: &Path, recorded: Option<&BTreeSet<String>>) -> BTreeSet<String> {
    let mut kept = recorded.cloned().unwrap_or_default();
    if let Some(current) = read_own(path) {
        kept.insert(digest(&current));
    }
    kept
}

fn still_ours(path: &Path, recorded: Option<&BTreeSet<String>>, legacy: bool) -> bool {
    match std::fs::symlink_metadata(path) {
        Err(_) => true,
        Ok(meta) if !meta.file_type().is_file() => false,
        Ok(_) => match recorded {
            Some(recorded) => {
                read_own(path).is_some_and(|current| recorded.contains(&digest(&current)))
            }
            None => legacy,
        },
    }
}

pub fn sync_hosts(user_data_dir: &Path, places: &Places) -> Probe {
    let dir = hosts_dir(user_data_dir);
    let (hosts, unusable) = installed_hosts(places);
    if !private_folder(&dir) {
        return probe(&dir, &hosts, unusable);
    }
    let managed = read_managed(&dir);
    let digests = read_digests(&dir);
    let legacy = std::fs::symlink_metadata(dir.join(MANAGED_DIGESTS)).is_err();
    let mut now_managed = BTreeSet::new();
    let mut now_digests = Digests::new();
    let mut to_write: Vec<(&String, &Vec<u8>, bool)> = Vec::new();
    for (name, bytes) in &hosts {
        let path = manifest_path(&dir, name);
        let recorded = digests.get(name);
        let ours = (managed.contains(name) || recorded.is_some())
            && (still_ours(&path, recorded, legacy)
                || (recorded.is_none()
                    && read_own(&path).is_some_and(|current| current == *bytes)));
        if !ours && std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        if read_own(&path).is_some_and(|current| current == *bytes) {
            now_managed.insert(name.clone());
            now_digests.insert(name.clone(), BTreeSet::from([digest(bytes)]));
        } else {
            to_write.push((name, bytes, ours));
        }
    }
    let mut ahead = digests.clone();
    for (name, bytes, ours) in &to_write {
        let accepted = ahead.entry((*name).clone()).or_default();
        if *ours && let Some(current) = read_own(&manifest_path(&dir, name)) {
            accepted.insert(digest(&current));
        }
        accepted.insert(digest(bytes));
    }
    let saved_ahead = !to_write.is_empty() && ahead != digests && save_digests(&dir, &ahead);
    let recorded_ahead = to_write.is_empty() || ahead == digests || saved_ahead;
    let on_disk = if saved_ahead { &ahead } else { &digests };
    for (name, bytes, ours) in to_write {
        if recorded_ahead && write_atomically(&manifest_path(&dir, name), bytes) {
            now_managed.insert(name.clone());
            now_digests.insert(name.clone(), BTreeSet::from([digest(bytes)]));
        } else if ours {
            now_managed.insert(name.clone());
            let kept = current_digests(&manifest_path(&dir, name), digests.get(name));
            if !kept.is_empty() {
                now_digests.insert(name.clone(), kept);
            }
        }
    }
    let listed: BTreeSet<String> = managed
        .union(&digests.keys().cloned().collect::<BTreeSet<String>>())
        .cloned()
        .collect();
    let gone: Vec<String> = listed.difference(&now_managed).cloned().collect();
    for name in gone {
        let path = manifest_path(&dir, &name);
        if !hosts.contains_key(&name)
            && still_ours(&path, digests.get(&name), legacy)
            && !remove_own(&path)
        {
            let kept = current_digests(&path, digests.get(&name));
            now_managed.insert(name.clone());
            if !kept.is_empty() {
                now_digests.insert(name, kept);
            }
        }
    }
    let digests_saved = now_digests == *on_disk || save_digests(&dir, &now_digests);
    if digests_saved && now_managed != managed {
        let names: Vec<&String> = now_managed.iter().collect();
        if let Ok(bytes) = serde_json::to_vec(&names) {
            write_atomically(&dir.join(MANAGED_LIST), &bytes);
        }
    }
    probe(&dir, &hosts, unusable)
}

fn probe(dir: &Path, hosts: &BTreeMap<String, Vec<u8>>, unusable: usize) -> Probe {
    let managed = read_managed(dir);
    let mut probe = Probe {
        found: hosts.len(),
        unusable,
        ..Probe::default()
    };
    for name in hosts.keys() {
        let present = manifest_path(dir, name).exists();
        if present && managed.contains(name) {
            probe.registered += 1;
        } else if present {
            probe.kept_theirs += 1;
        } else {
            probe.missing += 1;
        }
    }
    probe
}

static LAUNCH_PROBE: Mutex<Option<Probe>> = Mutex::new(None);

pub fn launch_props() -> Map<String, Value> {
    LAUNCH_PROBE
        .lock()
        .map(|probe| probe.props())
        .unwrap_or_default()
}

static SYNCING: Mutex<()> = Mutex::new(());
static RESYNC_QUEUED: AtomicBool = AtomicBool::new(false);
static WATCHED: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn sync_at_launch(user_data_dir: &Path) {
    let probe = {
        let _one_at_a_time = SYNCING.lock();
        sync_hosts(user_data_dir, &Places::default())
    };
    *LAUNCH_PROBE.lock() = Some(probe);
    let first = WATCHED
        .lock()
        .replace(user_data_dir.to_path_buf())
        .is_none();
    if first {
        platform::observe_activation(resync_after_activation);
    }
}

fn resync_after_activation() {
    if RESYNC_QUEUED.swap(true, Ordering::AcqRel) {
        return;
    }
    let carried = crate::counted::carried();
    let spawned = std::thread::Builder::new()
        .name("ardia-native-messaging".into())
        .spawn(move || {
            let _counting = carried.enter();
            std::thread::sleep(ACTIVATION_RESYNC_DELAY);
            RESYNC_QUEUED.store(false, Ordering::Release);
            let Some(dir) = WATCHED.lock().clone() else {
                return;
            };
            let _one_at_a_time = SYNCING.lock();
            sync_hosts(&dir, &Places::default());
        });
    if spawned.is_err() {
        RESYNC_QUEUED.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    pub fn observe_activation(run: fn()) {
        unsafe {
            let center: Option<Retained<AnyObject>> =
                msg_send![class!(NSNotificationCenter), defaultCenter];
            let queue: Option<Retained<AnyObject>> = msg_send![class!(NSOperationQueue), mainQueue];
            let (Some(center), Some(queue)) = (center, queue) else {
                return;
            };
            let block = RcBlock::new(move |_: NonNull<AnyObject>| run());
            let name = NSString::from_str("NSApplicationDidBecomeActiveNotification");
            let nothing: *const AnyObject = std::ptr::null();
            let observer: Option<Retained<AnyObject>> = msg_send![
                &*center,
                addObserverForName: &*name,
                object: nothing,
                queue: &*queue,
                usingBlock: &*block
            ];
            std::mem::forget(observer);
            std::mem::forget(block);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    pub fn observe_activation(_run: fn()) {}
}

#[cfg(test)]
mod tests;
