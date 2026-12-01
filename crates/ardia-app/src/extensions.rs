use std::sync::Arc;

use ardia_engine::{EngineTabId, ExtensionActionStates, ExtensionViewKind, Services, TabCommand};
use ardia_state::{ProfileId, TabId, WindowId};
use ardia_ui::host_data::{ExtensionItem, ExtensionList, ExtensionPopupView, HostTopics};
use ardia_ui::primitives::favicon::decode_data_uri;
use serde_json::{Value, json};

use crate::coordinator::AppCoordinator;

pub const MAX_DROPPED_CRX: u64 = 1 << 30;
pub const DROPPED_CRX_FOLDER: &str = "DroppedExtensions";
const STAGED_CRX_NAME: &str = "extension.crx";
const STAGING_PREFIX: &str = "ardia-crx-";
const STAGING_MARKER: &str = ".ardia-staged-crx";

#[cfg(all(test, unix))]
thread_local! {
    static AFTER_STAGING_LISTED: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(unix)]
static STAGED_THIS_RUN: parking_lot::Mutex<std::collections::BTreeSet<String>> =
    parking_lot::Mutex::new(std::collections::BTreeSet::new());

pub struct StagedCrx {
    pub folder: std::path::PathBuf,
    pub file: std::path::PathBuf,
    #[cfg(unix)]
    root: std::os::fd::OwnedFd,
    #[cfg(unix)]
    name: String,
}

#[cfg(unix)]
impl Drop for StagedCrx {
    fn drop(&mut self) {
        use std::os::fd::AsFd;
        if let Ok(name) = std::ffi::CString::new(self.name.as_str()) {
            match remove_staged_folder(self.root.as_fd(), &name) {
                Ok(true) => {}
                Ok(false) => log::warn!("a staged extension's folder changed, so it was left"),
                Err(problem) => log::warn!("a staged extension wasn't removed: {problem}"),
            }
        }
        STAGED_THIS_RUN.lock().remove(&self.name);
    }
}

#[cfg(unix)]
fn refused(why: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, why.to_owned())
}

#[cfg(unix)]
fn owned_fd(fd: libc::c_int) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn open_dir_at(
    parent: std::os::fd::BorrowedFd<'_>,
    name: &std::ffi::CStr,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::AsRawFd;
    owned_fd(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    })
}

#[cfg(unix)]
fn private_staging_folder(owner: u32, mode: u32, me: u32) -> std::io::Result<()> {
    if owner != me {
        return Err(refused("the staging folder belongs to someone else"));
    }
    if mode & 0o077 != 0 {
        return Err(refused("the staging folder is open to other users"));
    }
    Ok(())
}

#[cfg(unix)]
fn open_staging_root(
    root: &std::path::Path,
    create: bool,
) -> std::io::Result<Option<std::os::fd::OwnedFd>> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    if create {
        if let Some(parent) = root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(root) {
            Err(problem) if problem.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(problem);
            }
            _ => {}
        }
    }
    let dir = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)
    {
        Ok(dir) => dir,
        Err(problem) if !create && problem.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(problem) if problem.raw_os_error() == Some(libc::ELOOP) => {
            return Err(refused("the staging folder is a link"));
        }
        Err(problem) => return Err(problem),
    };
    let meta = dir.metadata()?;
    if !meta.is_dir() {
        return Err(refused("the staging folder isn't a folder"));
    }
    private_staging_folder(meta.uid(), meta.mode(), unsafe { libc::geteuid() })?;
    Ok(Some(dir.into()))
}

#[cfg(unix)]
fn entries_of(dir: std::os::fd::BorrowedFd<'_>) -> std::io::Result<Vec<std::ffi::CString>> {
    use std::os::fd::{AsRawFd, IntoRawFd};
    let copy = owned_fd(unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) })?;
    let stream = unsafe { libc::fdopendir(copy.as_raw_fd()) };
    if stream.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let _ = copy.into_raw_fd();
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    loop {
        crate::posix::clear_errno();
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let problem = std::io::Error::last_os_error();
            if problem.raw_os_error().is_some_and(|code| code != 0) {
                unsafe { libc::closedir(stream) };
                return Err(problem);
            }
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            names.push(name.to_owned());
        }
    }
    unsafe { libc::closedir(stream) };
    Ok(names)
}

#[cfg(unix)]
fn is_staging_name(name: &[u8]) -> bool {
    name.strip_prefix(STAGING_PREFIX.as_bytes())
        .is_some_and(|id| id.len() == 32 && id.iter().all(u8::is_ascii_hexdigit))
}

#[cfg(unix)]
fn entry_info(
    dir: std::os::fd::BorrowedFd<'_>,
    name: &std::ffi::CStr,
) -> std::io::Result<libc::stat> {
    use std::os::fd::AsRawFd;
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut info,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(unix)]
fn remove_staged_folder(
    root: std::os::fd::BorrowedFd<'_>,
    name: &std::ffi::CStr,
) -> std::io::Result<bool> {
    use std::os::fd::{AsFd, AsRawFd};
    if !is_staging_name(name.to_bytes()) {
        return Ok(false);
    }
    let dir = match open_dir_at(root, name) {
        Ok(dir) => dir,
        Err(problem)
            if matches!(
                problem.raw_os_error(),
                Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR)
            ) =>
        {
            return Ok(false);
        }
        Err(problem) => return Err(problem),
    };
    let me = unsafe { libc::geteuid() };
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir.as_raw_fd(), &mut info) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if info.st_uid != me {
        return Ok(false);
    }
    let marker = std::ffi::CString::new(STAGING_MARKER).map_err(|_| refused("bad name"))?;
    let staged = std::ffi::CString::new(STAGED_CRX_NAME).map_err(|_| refused("bad name"))?;
    let entries = entries_of(dir.as_fd())?;
    if !entries.contains(&marker) || entries.iter().any(|e| *e != marker && *e != staged) {
        return Ok(false);
    }
    let ours = |name: &std::ffi::CStr| {
        entry_info(dir.as_fd(), name)
            .map(|info| info.st_mode & libc::S_IFMT == libc::S_IFREG && info.st_uid == me)
    };
    if !ours(&marker)? || (entries.contains(&staged) && !ours(&staged)?) {
        return Ok(false);
    }
    #[cfg(test)]
    AFTER_STAGING_LISTED.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
    for file in [&staged, &marker] {
        if !entries.contains(file) {
            continue;
        }
        if !ours(file)? {
            return Ok(false);
        }
        if unsafe { libc::unlinkat(dir.as_raw_fd(), file.as_ptr(), 0) } != 0 {
            let problem = std::io::Error::last_os_error();
            if problem.raw_os_error() != Some(libc::ENOENT) {
                return Err(problem);
            }
        }
    }
    drop(dir);
    if unsafe { libc::unlinkat(root.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        let problem = std::io::Error::last_os_error();
        return match problem.raw_os_error() {
            Some(libc::ENOENT) => Ok(true),
            Some(libc::ENOTEMPTY | libc::EEXIST) => Ok(false),
            _ => Err(problem),
        };
    }
    Ok(true)
}

#[cfg(unix)]
pub fn stage_dropped_crx(
    path: &std::path::Path,
    root: &std::path::Path,
    limit: u64,
) -> std::io::Result<StagedCrx> {
    use std::io::Read;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::fs::OpenOptionsExt;
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("crx"))
    {
        return Err(refused("not an absolute path to a .crx file"));
    }
    let source = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let meta = source.metadata()?;
    if !meta.is_file() {
        return Err(refused("not a regular file"));
    }
    if meta.len() > limit {
        return Err(refused("over the size limit"));
    }
    let Some(root_fd) = open_staging_root(root, true)? else {
        return Err(refused("the staging folder is missing"));
    };
    let name = format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4().simple());
    let folder_name = std::ffi::CString::new(name.as_str()).map_err(|_| refused("bad name"))?;
    let file_name = std::ffi::CString::new(STAGED_CRX_NAME).map_err(|_| refused("bad name"))?;
    STAGED_THIS_RUN.lock().insert(name.clone());
    if unsafe { libc::mkdirat(root_fd.as_raw_fd(), folder_name.as_ptr(), 0o700) } != 0 {
        let problem = std::io::Error::last_os_error();
        STAGED_THIS_RUN.lock().remove(&name);
        return Err(problem);
    }
    let folder = root.join(&name);
    let staged = StagedCrx {
        file: folder.join(STAGED_CRX_NAME),
        folder,
        root: root_fd,
        name,
    };
    let folder_fd = open_dir_at(staged.root.as_fd(), &folder_name)?;
    let marker = std::ffi::CString::new(STAGING_MARKER).map_err(|_| refused("bad name"))?;
    drop(owned_fd(unsafe {
        libc::openat(
            folder_fd.as_raw_fd(),
            marker.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    })?);
    let mut out = std::fs::File::from(owned_fd(unsafe {
        libc::openat(
            folder_fd.as_raw_fd(),
            file_name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    })?);
    let copied = std::io::copy(&mut source.take(limit + 1), &mut out)?;
    if copied > limit {
        return Err(refused("over the size limit"));
    }
    out.sync_all()?;
    Ok(staged)
}

#[cfg(unix)]
pub fn reclaim_dropped_crx_staging(root: &std::path::Path) -> std::io::Result<usize> {
    use std::os::fd::AsFd;
    let Some(dir) = open_staging_root(root, false)? else {
        return Ok(0);
    };
    let mut reclaimed = 0;
    for name in entries_of(dir.as_fd())? {
        let staged_now = STAGED_THIS_RUN.lock();
        if name.to_str().is_ok_and(|name| staged_now.contains(name)) {
            continue;
        }
        match remove_staged_folder(dir.as_fd(), &name) {
            Ok(true) => reclaimed += 1,
            Ok(false) => {}
            Err(problem) => log::warn!("an abandoned staged extension wasn't removed: {problem}"),
        }
    }
    Ok(reclaimed)
}

#[cfg(not(unix))]
pub fn stage_dropped_crx(
    path: &std::path::Path,
    root: &std::path::Path,
    limit: u64,
) -> std::io::Result<StagedCrx> {
    let _ = (path, root, limit);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Installing a dropped extension needs Ardia on macOS or Linux for now.",
    ))
}

#[cfg(not(unix))]
pub fn reclaim_dropped_crx_staging(root: &std::path::Path) -> std::io::Result<usize> {
    let _ = root;
    Ok(0)
}

pub const POPUP_SIZE: (f32, f32) = (25.0, 25.0);

#[derive(Clone, Debug, PartialEq)]
pub struct SidePanelCard {
    pub url: String,
    pub engine_tab: EngineTabId,
    pub owners: std::collections::HashSet<TabId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidePanelEntry {
    pub extension_id: String,
    pub engine_tab: Option<EngineTabId>,
    pub tab: Option<TabId>,
    pub hidden: bool,
    pub shown_tabs: std::collections::HashSet<TabId>,
    pub closed_tabs: std::collections::HashSet<TabId>,
    pub cards: Vec<SidePanelCard>,
    pub synced_for: Option<TabId>,
    pub sync_queued: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PopupEntry {
    pub extension_id: String,
    pub name: String,
    pub engine_tab: EngineTabId,
    pub opened_on: TabId,
    pub size: (f32, f32),
    pub sized: bool,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn image_of(url: &str) -> Option<Arc<gpui::Image>> {
    url.starts_with("data:")
        .then(|| decode_data_uri(url))
        .flatten()
}

pub fn parse_list(reply: &Value, private: bool) -> Vec<ExtensionItem> {
    let rows = reply
        .get("extensions")
        .or(Some(reply))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let id = text(row, "id");
            if id.is_empty() || (private && !flag(row, "incognito")) {
                return None;
            }
            let action_icon = text(row, "actionIcon");
            let icon = image_of(&action_icon).or_else(|| image_of(&text(row, "icon")));
            Some(ExtensionItem {
                name: Some(text(row, "name"))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| id.clone()),
                id,
                icon,
                enabled: flag(row, "enabled"),
                pinned: flag(row, "pinned"),
                pinned_index: row
                    .get("pinnedIndex")
                    .and_then(Value::as_u64)
                    .and_then(|index| u32::try_from(index).ok()),
                has_action: row
                    .get("hasAction")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                action_title: text(row, "actionTitle"),
                badge: String::new(),
                badge_color: None,
                badge_text_color: None,
                action_enabled: true,
                may_modify: flag(row, "mayModify"),
                options_url: Some(text(row, "optionsUrl")).filter(|url| !url.is_empty()),
                from_web_store: flag(row, "fromWebStore"),
                side_panel: !text(row, "sidePanel").is_empty(),
            })
        })
        .collect()
}

pub fn with_action_states(
    items: &[ExtensionItem],
    states: &ExtensionActionStates,
) -> Vec<ExtensionItem> {
    items
        .iter()
        .map(|item| {
            let mut item = item.clone();
            if let Some(state) = states.get(&item.id) {
                if !state.title.is_empty() {
                    item.action_title = state.title.clone();
                }
                item.badge = state.badge_text.chars().take(4).collect();
                item.badge_color = state.badge_color.clone();
                item.badge_text_color = state.badge_text_color.clone();
                item.action_enabled = state.enabled;
                if let Some(icon) = state.icon.as_deref().and_then(image_of) {
                    item.icon = Some(icon);
                }
            }
            item
        })
        .collect()
}

fn popup_url(states: &ExtensionActionStates, extension_id: &str) -> Option<String> {
    let popup = states.get(extension_id)?.popup.as_ref()?;
    let url = popup
        .as_str()
        .map(str::to_owned)
        .or_else(|| popup.get("url").and_then(Value::as_str).map(str::to_owned))?;
    url.starts_with("chrome-extension://").then_some(url)
}

impl AppCoordinator {
    fn extension_profile(&self, window: &WindowId) -> Option<(ProfileId, bool)> {
        let state = self.store.snapshot();
        let profile = state.window(window.as_str())?.profile_id.clone();
        if profile.is_incognito() {
            Some((profile.incognito_original(), true))
        } else {
            Some((profile, false))
        }
    }

    fn shown_tab(&self, window: &WindowId) -> Option<TabId> {
        self.store
            .snapshot()
            .active_tab(window.as_str())
            .map(|tab| tab.id.clone())
    }

    pub(crate) fn extension_list(&self, window: &WindowId) -> ExtensionList {
        let shown = self.shown_tab(window);
        let cached = self.bridge.lock().toolbar_snapshots.get(window).cloned();
        match cached {
            Some((tab, list)) if tab == shown && list.loaded => list,
            Some((_, list)) => {
                self.schedule_snapshot(window);
                list
            }
            None => {
                self.schedule_snapshot(window);
                ExtensionList {
                    profile: self.extension_profile(window).map(|(profile, _)| profile),
                    loaded: false,
                    items: Arc::default(),
                }
            }
        }
    }

    fn schedule_snapshot(&self, window: &WindowId) {
        if !self.bridge.lock().snapshots_pending.insert(window.clone()) {
            return;
        }
        let window = window.clone();
        self.post(move |coordinator| coordinator.rebuild_snapshot(&window));
    }

    fn refresh_snapshots(&self) {
        let windows: Vec<WindowId> = self
            .bridge
            .lock()
            .toolbar_snapshots
            .keys()
            .cloned()
            .collect();
        for window in windows {
            self.schedule_snapshot(&window);
        }
    }

    fn rebuild_snapshot(&self, window: &WindowId) {
        self.bridge.lock().snapshots_pending.remove(window);
        if self.store.snapshot().window(window.as_str()).is_none() {
            self.bridge.lock().toolbar_snapshots.remove(window);
            return;
        }
        let shown = self.shown_tab(window);
        let list = self.build_extension_list(window, shown.as_ref());
        let changed = {
            let mut bridge = self.bridge.lock();
            let changed = bridge
                .toolbar_snapshots
                .get(window)
                .is_none_or(|(tab, known)| *tab != shown || *known != list);
            if list.loaded || !bridge.toolbar_snapshots.contains_key(window) {
                bridge
                    .toolbar_snapshots
                    .insert(window.clone(), (shown, list));
            }
            changed
        };
        if changed {
            self.signal.emit(HostTopics::EXTENSIONS);
        }
    }

    fn build_extension_list(&self, window: &WindowId, shown: Option<&TabId>) -> ExtensionList {
        let Some((profile, private)) = self.extension_profile(window) else {
            return ExtensionList::default();
        };
        let cached = self.bridge.lock().extension_lists.get(&profile).cloned();
        let Some(items) = cached else {
            self.fetch_extensions(&profile);
            return ExtensionList {
                profile: Some(profile),
                loaded: false,
                items: Arc::default(),
            };
        };
        let visible: Vec<ExtensionItem> = items
            .iter()
            .filter(|(_, incognito)| !private || *incognito)
            .map(|(item, _)| item.clone())
            .collect();
        let states = shown
            .map(|tab| self.tab_action_states(tab, &visible))
            .unwrap_or_default();
        ExtensionList {
            profile: Some(profile),
            loaded: true,
            items: Arc::new(with_action_states(&visible, &states)),
        }
    }

    fn tab_action_states(&self, tab: &TabId, items: &[ExtensionItem]) -> ExtensionActionStates {
        if let Some(known) = self.bridge.lock().action_states.get(tab) {
            return known.clone();
        }
        let ids: Vec<String> = items
            .iter()
            .filter(|item| item.enabled && item.has_action)
            .map(|item| item.id.clone())
            .collect();
        let (Some(engine_tab), Some(engine)) = (self.engine_tab(tab), self.engine()) else {
            return ExtensionActionStates::new();
        };
        if ids.is_empty() {
            return ExtensionActionStates::new();
        }
        ardia_telemetry::counts::count("extension_action_state_requests");
        let states = engine
            .extension_action_states(engine_tab, &ids)
            .unwrap_or_else(|problem| {
                ardia_telemetry::counts::count("extension_action_state_failures");
                log::debug!("{tab} has no extension action states: {problem}");
                ExtensionActionStates::new()
            });
        self.bridge
            .lock()
            .action_states
            .insert(tab.clone(), states.clone());
        states
    }

    pub(crate) fn fetch_extensions(&self, profile: &ProfileId) {
        let (Some(engine), Some(dir)) = (self.engine(), self.service_profile_dir(profile)) else {
            return;
        };
        let watch = {
            let mut bridge = self.bridge.lock();
            if !bridge.extension_loading.insert(profile.clone()) {
                return;
            }
            bridge.extension_watched.insert(profile.clone())
        };
        let services = Services::new(engine.as_ref(), &dir);
        if watch {
            let watching = services.extensions().watch_actions();
            self.spawn(async move {
                if let Err(problem) = watching.await {
                    log::debug!("extension actions aren't watched: {problem}");
                }
            });
        }
        let first_load = !profile.is_incognito()
            && EXTENSIONS_LOAD_REPORTED
                .lock()
                .insert(profile.as_str().to_owned());
        let health = first_load.then(|| services.extensions().load_health());
        let default_profile =
            self.store().snapshot().settings.default_profile_id == profile.as_str();
        let consent = crate::counted::token();
        let reply = services.extensions().list();
        let me = self.weak();
        let profile = profile.clone();
        let data_dir = self.config.data_dir.clone();
        let profile_dir = dir.clone();
        self.spawn(async move {
            if let Some(health) = health
                && let Ok(health) = health.await
            {
                let valid = ardia_telemetry::consent::still_valid(consent.as_ref());
                let change = data_dir.as_deref().map(|dir| {
                    with_load_health(dir, |book| {
                        book.exchange(profile.as_str(), &health, consent.as_ref(), valid)
                    })
                });
                note_extensions_loaded(
                    &health,
                    default_profile,
                    change.unwrap_or_default(),
                    consent.as_ref(),
                );
            }
            let listed = reply.await;
            let Some(me) = me.upgrade() else {
                return;
            };
            me.read_new_tab_list(&profile, listed.as_ref().ok().cloned(), profile_dir);
            let items = match listed {
                Ok(value) => {
                    let all = parse_list(&value, false);
                    note_extensions_installed(&profile, &all);
                    let private: Vec<String> = parse_list(&value, true)
                        .into_iter()
                        .map(|item| item.id)
                        .collect();
                    all.into_iter()
                        .map(|item| {
                            let incognito = private.contains(&item.id);
                            (item, incognito)
                        })
                        .collect()
                }
                Err(problem) => {
                    log::warn!("the extensions of {profile} didn't load: {problem}");
                    Vec::new()
                }
            };
            {
                let mut bridge = me.bridge.lock();
                bridge.extension_loading.remove(&profile);
                bridge.extension_lists.insert(profile, items);
            }
            me.password_app_lists_changed();
            me.refresh_snapshots();
        });
    }

    pub(crate) fn extensions_changed(&self) {
        let stale: Vec<ProfileId> = {
            let mut bridge = self.bridge.lock();
            bridge.action_states.clear();
            bridge
                .extension_lists
                .drain()
                .map(|(profile, _)| profile)
                .collect()
        };
        for profile in stale {
            self.fetch_extensions(&profile);
        }
        self.refresh_extension_settings();
        self.refresh_snapshots();
    }

    pub(crate) fn extension_actions_changed(&self) {
        ardia_telemetry::counts::count("extension_action_refreshes");
        self.bridge.lock().action_states.clear();
        self.refresh_snapshots();
    }

    pub(crate) fn pin_extension(&self, window: &WindowId, extension_id: &str, pinned: bool) {
        let Some((profile, _)) = self.extension_profile(window) else {
            return;
        };
        let (Some(engine), Some(dir)) = (self.engine(), self.service_profile_dir(&profile)) else {
            return;
        };
        if let Some(items) = self.bridge.lock().extension_lists.get_mut(&profile) {
            let next = items
                .iter()
                .filter_map(|(item, _)| item.pinned_index)
                .max()
                .map_or(0, |last| last + 1);
            if let Some((item, _)) = items.iter_mut().find(|(item, _)| item.id == extension_id) {
                item.pinned = pinned;
                item.pinned_index = pinned.then_some(next);
            }
        }
        self.refresh_snapshots();
        let reply = Services::new(engine.as_ref(), &dir)
            .extensions()
            .configure(extension_id, json!({ "pinned": pinned }));
        let me = self.weak();
        let id = extension_id.to_owned();
        self.spawn(async move {
            let configured = reply.await;
            let Some(me) = me.upgrade() else {
                return;
            };
            if let Err(problem) = configured {
                log::warn!(
                    "{id} couldn't be {}: {problem}",
                    if pinned { "pinned" } else { "unpinned" }
                );
            }
            me.bridge.lock().extension_lists.remove(&profile);
            me.fetch_extensions(&profile);
        });
    }

    pub(crate) fn run_extension_action(&self, tab: &TabId, extension_id: &str) {
        let Some(window) = self.window_of(tab) else {
            return;
        };
        let same = self
            .bridge
            .lock()
            .popups
            .get(&window)
            .is_some_and(|popup| popup.extension_id == extension_id);
        self.close_popup(&window);
        if same {
            return;
        }
        let (Some(engine_tab), Some(engine)) = (self.engine_tab(tab), self.engine()) else {
            log::debug!("{tab} has no page yet to run {extension_id}");
            return;
        };
        match engine.execute_extension_action(engine_tab, extension_id) {
            Ok(result) if result == "popup" => {
                self.open_extension_popup(&window, tab, extension_id)
            }
            Ok(result) if result == "none" => {}
            Ok(result) => log::debug!("{extension_id} answered its click with {result}"),
            Err(problem) => log::warn!("{tab} couldn't run {extension_id}: {problem}"),
        }
    }

    pub(crate) fn open_extension_popup(&self, window: &WindowId, tab: &TabId, extension_id: &str) {
        let (Some(engine_tab), Some(engine), Some(engine_window), Some(profile)) = (
            self.engine_tab(tab),
            self.engine(),
            self.engine_window(window),
            self.engine_profile_of(tab),
        ) else {
            return;
        };
        let ids = [extension_id.to_owned()];
        let states = engine
            .extension_action_states(engine_tab, &ids)
            .unwrap_or_default();
        if self
            .store
            .snapshot()
            .window(window.as_str())
            .is_some_and(|w| w.profile_id.is_incognito())
        {
            ardia_telemetry::counts::count("private_window_extension_opens");
        }
        let Some(url) = popup_url(&states, extension_id) else {
            log::debug!("{extension_id} has no popup on {tab}");
            return;
        };
        let opened = match engine.open_extension_view(
            engine_window,
            &url,
            profile,
            ExtensionViewKind::Popup,
        ) {
            Ok(Some(opened)) => opened,
            Ok(None) => return,
            Err(problem) => {
                log::warn!("the popup of {extension_id} didn't open: {problem}");
                return;
            }
        };
        let name = self
            .extension_profile(window)
            .and_then(|(profile, _)| {
                self.bridge
                    .lock()
                    .extension_lists
                    .get(&profile)
                    .and_then(|items| items.iter().find(|(item, _)| item.id == extension_id))
                    .map(|(item, _)| item.name.clone())
            })
            .unwrap_or_else(|| extension_id.to_owned());
        {
            let mut bridge = self.bridge.lock();
            bridge.popup_tabs.insert(opened, window.clone());
            bridge.popups.insert(
                window.clone(),
                PopupEntry {
                    extension_id: extension_id.to_owned(),
                    name,
                    engine_tab: opened,
                    opened_on: tab.clone(),
                    size: POPUP_SIZE,
                    sized: false,
                },
            );
        }
        if self.backend() == ardia_engine::EngineBackend::Mac
            && let (Some(side), Ok(view)) = (self.side(), engine.native_view_handle(opened))
        {
            side.borrow_mut().views.insert(opened, view);
        }
        self.signal.emit(HostTopics::EXTENSIONS);
    }

    pub(crate) fn popup_view(&self, window: &WindowId) -> Option<ExtensionPopupView> {
        let entry = self.bridge.lock().popups.get(window).cloned()?;
        if self.shown_tab(window).as_ref() != Some(&entry.opened_on) {
            let window = window.clone();
            self.post(move |coordinator| coordinator.close_popup(&window));
            return None;
        }
        let view = self.side().and_then(|side| {
            side.borrow()
                .views
                .get(&entry.engine_tab)
                .map(ardia_engine::NativeView::handle)
        });
        Some(ExtensionPopupView {
            extension_id: entry.extension_id,
            name: entry.name,
            view,
            size: entry.size,
            sized: entry.sized,
        })
    }

    pub(crate) fn close_popup(&self, window: &WindowId) {
        let Some(entry) = self.bridge.lock().popups.remove(window) else {
            return;
        };
        self.bridge.lock().popup_tabs.remove(&entry.engine_tab);
        if let Some(side) = self.side() {
            let view = side.borrow_mut().views.remove(&entry.engine_tab);
            drop(view);
        }
        if let Some(engine) = self.engine()
            && let Err(problem) = engine.tab_command(entry.engine_tab, TabCommand::CloseNow)
        {
            log::debug!(
                "the popup of {} was already gone: {problem}",
                entry.extension_id
            );
        }
        self.signal.emit(HostTopics::EXTENSIONS);
    }

    pub(crate) fn uninstall_extension(&self, window: &WindowId, extension_id: &str) {
        let Some((profile, _)) = self.extension_profile(window) else {
            return;
        };
        let (Some(engine), Some(dir)) = (self.engine(), self.service_profile_dir(&profile)) else {
            return;
        };
        let open = self
            .bridge
            .lock()
            .popups
            .iter()
            .filter(|(_, popup)| popup.extension_id == extension_id)
            .map(|(window, _)| window.clone())
            .collect::<Vec<_>>();
        for window in open {
            self.close_popup(&window);
        }
        let panels: Vec<WindowId> = self
            .bridge
            .lock()
            .side_panels
            .iter()
            .filter(|(_, panel)| panel.extension_id == extension_id)
            .map(|(window, _)| window.clone())
            .collect();
        for window in panels {
            self.shut_side_panel(&window);
        }
        let reply = Services::new(engine.as_ref(), &dir)
            .extensions()
            .uninstall(extension_id);
        let me = self.weak();
        let id = extension_id.to_owned();
        self.spawn(async move {
            let removed = reply.await;
            let Some(me) = me.upgrade() else {
                return;
            };
            if let Err(problem) = removed {
                log::warn!("{id} couldn't be removed: {problem}");
            }
            me.bridge.lock().extension_lists.remove(&profile);
            me.fetch_extensions(&profile);
        });
    }

    pub(crate) fn reorder_extension(&self, window: &WindowId, extension_id: &str, to: usize) {
        if self
            .store
            .snapshot()
            .window(window.as_str())
            .is_none_or(|w| w.profile_id.is_incognito())
        {
            return;
        }
        let Some((profile, _)) = self.extension_profile(window) else {
            return;
        };
        let (Some(engine), Some(dir)) = (self.engine(), self.service_profile_dir(&profile)) else {
            return;
        };
        let moved = {
            let mut bridge = self.bridge.lock();
            let Some(items) = bridge.extension_lists.get_mut(&profile) else {
                return;
            };
            let mut shown: Vec<(String, Option<u32>)> = items
                .iter()
                .filter(|(item, _)| item.enabled && item.pinned)
                .map(|(item, _)| (item.id.clone(), item.pinned_index))
                .collect();
            shown.sort_by_key(|(_, index)| index.unwrap_or(u32::MAX));
            let Some((slots, pinned_index)) =
                ardia_ui::host_data::moved_toolbar_order(&shown, extension_id, to)
            else {
                return;
            };
            for (item, _) in items.iter_mut() {
                if let Some((_, slot)) = slots.iter().find(|(id, _)| *id == item.id) {
                    item.pinned_index = Some(*slot);
                }
            }
            pinned_index
        };
        self.refresh_snapshots();
        let reply = Services::new(engine.as_ref(), &dir)
            .extensions()
            .configure(extension_id, json!({ "pinnedIndex": moved }));
        let me = self.weak();
        let id = extension_id.to_owned();
        self.spawn(async move {
            let configured = reply.await;
            let Some(me) = me.upgrade() else {
                return;
            };
            if let Err(problem) = configured {
                log::warn!("{id} couldn't move: {problem}");
                me.bridge.lock().extension_lists.remove(&profile);
                me.fetch_extensions(&profile);
            }
        });
    }

    pub(crate) fn flip_side_panel(&self, window: &WindowId, extension_id: &str) {
        let showing = self
            .bridge
            .lock()
            .side_panels
            .get(window)
            .is_some_and(|panel| panel.extension_id == extension_id && !panel.hidden);
        if showing {
            self.close_side_panel_on_tab(window);
        } else {
            self.open_side_panel(window, extension_id);
        }
    }

    pub(crate) fn side_panel_requested(&self, tab: Option<EngineTabId>, panel: &Value) {
        let Some(window) = tab
            .and_then(|tab| self.state_tab(tab))
            .and_then(|tab| self.window_of(&tab))
        else {
            return;
        };
        let extension_id = text(panel, "extensionId");
        if extension_id.is_empty() {
            return;
        }
        if flag(panel, "open") {
            self.open_side_panel(&window, &extension_id);
        } else if self
            .bridge
            .lock()
            .side_panels
            .get(&window)
            .is_some_and(|entry| entry.extension_id == extension_id)
        {
            self.shut_side_panel(&window);
        }
    }

    fn panel_page(&self, window: &WindowId) -> Option<TabId> {
        let state = self.store.snapshot();
        state
            .shown_peek(window.as_str())
            .map(|peek| peek.tab_id.clone())
            .or_else(|| state.active_tab(window.as_str()).map(|tab| tab.id.clone()))
    }

    fn open_side_panel(&self, window: &WindowId, extension_id: &str) {
        let reopening = self
            .bridge
            .lock()
            .side_panels
            .get(window)
            .is_none_or(|panel| panel.extension_id != extension_id);
        if reopening {
            self.shut_side_panel(window);
            self.bridge.lock().side_panels.insert(
                window.clone(),
                SidePanelEntry {
                    extension_id: extension_id.to_owned(),
                    hidden: true,
                    ..SidePanelEntry::default()
                },
            );
        }
        if let Some(tab) = self.panel_page(window)
            && let Some(entry) = self.bridge.lock().side_panels.get_mut(window)
        {
            entry.closed_tabs.remove(&tab);
        }
        self.sync_side_panel(window);
    }

    pub(crate) fn close_side_panel_on_tab(&self, window: &WindowId) {
        let tab = self.panel_page(window);
        let others = {
            let state = self.store.snapshot();
            let mut bridge = self.bridge.lock();
            let Some(entry) = bridge.side_panels.get_mut(window) else {
                return;
            };
            let Some(tab) = tab.or_else(|| entry.tab.clone()) else {
                drop(bridge);
                self.shut_side_panel(window);
                return;
            };
            entry.shown_tabs.remove(&tab);
            entry.closed_tabs.insert(tab);
            entry.shown_tabs.iter().any(|id| {
                state
                    .tab(id.as_str())
                    .is_some_and(|t| &t.window_id == window)
            })
        };
        if others {
            self.hide_side_panel(window);
        } else {
            self.shut_side_panel(window);
        }
    }

    fn hide_side_panel(&self, window: &WindowId) {
        let changed = self
            .bridge
            .lock()
            .side_panels
            .get_mut(window)
            .is_some_and(|entry| !std::mem::replace(&mut entry.hidden, true));
        if changed {
            self.signal.emit(HostTopics::EXTENSIONS);
        }
    }

    fn sync_side_panel(&self, window: &WindowId) {
        let Some((extension_id, closed)) = ({
            let tab = self.panel_page(window);
            let mut bridge = self.bridge.lock();
            bridge.side_panels.get_mut(window).map(|entry| {
                entry.synced_for = tab.clone();
                (
                    entry.extension_id.clone(),
                    tab.as_ref().is_some_and(|t| entry.closed_tabs.contains(t)),
                )
            })
        }) else {
            return;
        };
        if closed {
            self.hide_side_panel(window);
            return;
        }
        let Some(tab) = self.panel_page(window) else {
            return;
        };
        let (Some(engine_tab), Some(engine), Some(engine_window), Some(profile)) = (
            self.engine_tab(&tab),
            self.engine(),
            self.engine_window(window),
            self.engine_profile_of(&tab),
        ) else {
            return;
        };
        let url = match engine.side_panel_url(engine_tab, &extension_id) {
            Ok(Some(url)) if url.starts_with("chrome-extension://") => Some(url),
            Ok(_) => None,
            Err(problem) => {
                log::warn!("the side panel of {extension_id} isn't available: {problem}");
                None
            }
        };
        let Some(url) = url else {
            log::debug!("{extension_id} has no side panel on {tab}");
            let none_left = {
                let mut bridge = self.bridge.lock();
                bridge.side_panels.get_mut(window).is_some_and(|entry| {
                    entry.shown_tabs.remove(&tab);
                    entry.cards.is_empty()
                })
            };
            if none_left {
                self.shut_side_panel(window);
            } else {
                self.hide_side_panel(window);
            }
            return;
        };
        let (warm, kept_for_tab) = self
            .bridge
            .lock()
            .side_panels
            .get(window)
            .and_then(|entry| {
                let card = entry.cards.iter().find(|card| card.url == url)?;
                let switched_back = entry.tab.as_ref() != Some(&tab) && card.owners.contains(&tab);
                Some((Some(card.engine_tab), switched_back))
            })
            .unwrap_or((None, false));
        if kept_for_tab {
            ardia_telemetry::counts::count("side_panels_kept_on_switch");
        }
        let opened = match warm {
            Some(opened) => opened,
            None => match engine.open_extension_view(
                engine_window,
                &url,
                profile,
                ExtensionViewKind::SidePanel,
            ) {
                Ok(Some(opened)) => {
                    if self.backend() == ardia_engine::EngineBackend::Mac
                        && let (Some(side), Ok(view)) =
                            (self.side(), engine.native_view_handle(opened))
                    {
                        side.borrow_mut().views.insert(opened, view);
                    }
                    self.bridge.lock().popup_tabs.insert(opened, window.clone());
                    opened
                }
                Ok(None) => return,
                Err(problem) => {
                    log::warn!("the side panel of {extension_id} didn't open: {problem}");
                    return;
                }
            },
        };
        let dropped = {
            let state = self.store.snapshot();
            let mut bridge = self.bridge.lock();
            let Some(entry) = bridge.side_panels.get_mut(window) else {
                return;
            };
            entry.shown_tabs.insert(tab.clone());
            if !entry.cards.iter().any(|card| card.engine_tab == opened) {
                entry.cards.push(SidePanelCard {
                    url,
                    engine_tab: opened,
                    owners: Default::default(),
                });
            }
            for card in &mut entry.cards {
                card.owners.remove(&tab);
                if card.engine_tab == opened {
                    card.owners.insert(tab.clone());
                }
            }
            let live = |id: &TabId| {
                state
                    .tab(id.as_str())
                    .is_some_and(|t| &t.window_id == window)
            };
            let closed = entry.closed_tabs.clone();
            let mut dropped = Vec::new();
            entry.cards.retain(|card| {
                let kept = card.engine_tab == opened
                    || card
                        .owners
                        .iter()
                        .any(|id| live(id) && !closed.contains(id));
                if !kept {
                    dropped.push(card.engine_tab);
                }
                kept
            });
            entry.engine_tab = Some(opened);
            entry.tab = Some(tab);
            entry.hidden = false;
            for gone in &dropped {
                bridge.popup_tabs.remove(gone);
            }
            dropped
        };
        for gone in dropped {
            self.close_panel_view(gone);
        }
        self.signal.emit(HostTopics::EXTENSIONS);
    }

    fn close_panel_view(&self, engine_tab: EngineTabId) {
        if let Some(side) = self.side() {
            let view = side.borrow_mut().views.remove(&engine_tab);
            drop(view);
        }
        if let Some(engine) = self.engine()
            && let Err(problem) = engine.tab_command(engine_tab, TabCommand::CloseNow)
        {
            log::debug!("the side panel was already gone: {problem}");
        }
    }

    pub(crate) fn shut_side_panel(&self, window: &WindowId) {
        let Some(entry) = self.bridge.lock().side_panels.remove(window) else {
            return;
        };
        for card in &entry.cards {
            self.bridge.lock().popup_tabs.remove(&card.engine_tab);
            self.close_panel_view(card.engine_tab);
        }
        self.signal.emit(HostTopics::EXTENSIONS);
    }

    pub(crate) fn side_panel_wanted(&self, window: &WindowId) -> bool {
        self.bridge.lock().side_panels.contains_key(window)
    }

    pub(crate) fn side_panel_view(
        &self,
        window: &WindowId,
    ) -> Option<ardia_ui::host_data::SidePanelView> {
        let page = self.panel_page(window);
        let stale = self
            .bridge
            .lock()
            .side_panels
            .get(window)
            .is_some_and(|entry| entry.synced_for != page && !entry.sync_queued);
        if stale {
            if let Some(entry) = self.bridge.lock().side_panels.get_mut(window) {
                entry.sync_queued = true;
            }
            let window = window.clone();
            self.post(move |me| {
                if let Some(entry) = me.bridge.lock().side_panels.get_mut(&window) {
                    entry.sync_queued = false;
                }
                me.sync_side_panel(&window);
            });
        }
        let entry = self
            .bridge
            .lock()
            .side_panels
            .get(window)
            .filter(|entry| !entry.hidden && entry.engine_tab.is_some())
            .cloned()?;
        let raw = self.extension_profile(window).and_then(|(profile, _)| {
            self.bridge
                .lock()
                .extension_lists
                .get(&profile)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|(item, _)| item.id == entry.extension_id)
                        .map(|(item, _)| item.clone())
                })
        });
        let item = raw.as_ref();
        let title = item
            .map(|item| {
                if item.action_title.is_empty() {
                    item.name.clone()
                } else {
                    item.action_title.clone()
                }
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Extension".to_owned());
        let view = entry.engine_tab.and_then(|engine_tab| {
            self.side().and_then(|side| {
                side.borrow()
                    .views
                    .get(&engine_tab)
                    .map(ardia_engine::NativeView::handle)
            })
        });
        Some(ardia_ui::host_data::SidePanelView {
            extension_id: entry.extension_id,
            title,
            icon: item.and_then(|item| item.icon.clone()),
            view,
        })
    }

    pub(crate) fn install_prompt_for(
        &self,
        window: &WindowId,
    ) -> Option<ardia_ui::host_data::ExtensionInstallView> {
        let focused = self.store.snapshot().focus_order.first().cloned();
        self.bridge
            .lock()
            .prompts
            .held()
            .into_iter()
            .find_map(|event| match event {
                ardia_engine::EngineEvent::ExtensionInstallPrompt { tab, prompt, .. } => {
                    let owner = tab
                        .and_then(|tab| self.state_tab(tab))
                        .and_then(|tab| self.window_of(&tab))
                        .or_else(|| focused.clone());
                    (owner.as_ref() == Some(window)).then(|| {
                        ardia_ui::host_data::ExtensionInstallView {
                            request_id: prompt.request_id.clone(),
                            name: prompt.name.clone(),
                            kind: prompt.kind.clone(),
                            icon: image_of(&prompt.icon),
                            permissions: prompt.permissions.clone(),
                        }
                    })
                }
                _ => None,
            })
    }

    pub(crate) fn install_dropped_crx(&self, window: &WindowId, path: &str) {
        if self
            .store
            .snapshot()
            .window(window.as_str())
            .is_none_or(|w| w.profile_id.is_incognito())
        {
            return;
        }
        let Some((profile, _)) = self.extension_profile(window) else {
            return;
        };
        let (Some(_), Some(dir), Some(data)) = (
            self.engine(),
            self.service_profile_dir(&profile),
            self.config.data_dir.clone(),
        ) else {
            return;
        };
        let source = std::path::PathBuf::from(path);
        let me = self.weak();
        let token = crate::counted::token();
        let posted = token.clone();
        let started = crate::counted::thread_under("crx-staging", token, move || {
            let staged =
                stage_dropped_crx(&source, &data.join(DROPPED_CRX_FOLDER), MAX_DROPPED_CRX);
            if staged.is_err() {
                ardia_telemetry::counts::count("dropped_crx_refused");
            }
            if let Some(me) = me.upgrade() {
                me.post_under(posted, move |me| me.install_staged_crx(staged, &dir));
            }
        });
        if let Err(problem) = started {
            self.notify(
                ardia_state::windows::ToastKind::Error,
                format!("Couldn't add the extension: {problem}"),
            );
        }
    }

    pub(crate) fn reclaim_dropped_crx_at_launch(&self) {
        let Some(data) = self.config.data_dir.clone() else {
            return;
        };
        let started =
            crate::counted::thread_under("crx-reclaim", crate::counted::token(), move || {
                match reclaim_dropped_crx_staging(&data.join(DROPPED_CRX_FOLDER)) {
                    Ok(reclaimed) => ardia_telemetry::counts::add(
                        "dropped_crx_staging_reclaimed",
                        reclaimed as u64,
                    ),
                    Err(problem) => {
                        log::warn!("abandoned staged extensions weren't reclaimed: {problem}")
                    }
                }
            });
        if let Err(problem) = started {
            log::warn!("abandoned staged extensions weren't reclaimed: {problem}");
        }
    }

    fn install_staged_crx(&self, staged: std::io::Result<StagedCrx>, dir: &str) {
        let staged = match staged {
            Ok(staged) => staged,
            Err(problem) => {
                self.notify(
                    ardia_state::windows::ToastKind::Error,
                    format!("Couldn't add the extension: {problem}"),
                );
                return;
            }
        };
        let Some(engine) = self.engine() else {
            return;
        };
        let reply = Services::new(engine.as_ref(), dir)
            .extensions()
            .install_crx(&staged.file.to_string_lossy());
        let me = self.weak();
        self.spawn(async move {
            let installed = reply.await;
            drop(staged);
            let Some(me) = me.upgrade() else {
                return;
            };
            match installed {
                Ok(_) => me.extensions_changed(),
                Err(problem) => me.notify(
                    ardia_state::windows::ToastKind::Error,
                    format!("Couldn't add the extension: {problem}"),
                ),
            }
        });
    }

    pub(crate) fn answer_install(&self, request_id: &str, accepted: bool) {
        if let Some(engine) = self.engine()
            && let Err(problem) = engine.resolve_extension_install(request_id, accepted)
        {
            log::warn!("the extension install answer didn't reach the engine: {problem}");
        }
        self.bridge
            .lock()
            .prompts
            .release(&ardia_engine::PromptKey::ExtensionInstall(
                request_id.to_owned(),
            ));
        self.signal.emit(HostTopics::EXTENSIONS);
        if accepted {
            self.extensions_changed();
        }
    }

    pub(crate) fn is_popup_tab(&self, tab: EngineTabId) -> bool {
        self.bridge.lock().popup_tabs.contains_key(&tab)
    }

    pub(crate) fn popup_tab_gone(&self, tab: EngineTabId) {
        let window = self.bridge.lock().popup_tabs.remove(&tab);
        let Some(window) = window else {
            return;
        };
        let removed = {
            let mut bridge = self.bridge.lock();
            let popup = match bridge.popups.get(&window) {
                Some(entry) if entry.engine_tab == tab => bridge.popups.remove(&window).is_some(),
                _ => false,
            };
            let panel = match bridge.side_panels.get_mut(&window) {
                Some(entry) if entry.cards.iter().any(|card| card.engine_tab == tab) => {
                    entry.cards.retain(|card| card.engine_tab != tab);
                    if entry.engine_tab == Some(tab) {
                        entry.engine_tab = None;
                        entry.hidden = true;
                    }
                    if entry.cards.is_empty() {
                        bridge.side_panels.remove(&window);
                    }
                    true
                }
                _ => false,
            };
            popup || panel
        };
        if let Some(side) = self.side() {
            let view = side.borrow_mut().views.remove(&tab);
            drop(view);
        }
        if removed {
            self.signal.emit(HostTopics::EXTENSIONS);
        }
    }

    pub(crate) fn popup_resized(&self, tab: EngineTabId, width: f64, height: f64) {
        let changed = {
            let mut bridge = self.bridge.lock();
            let Some(window) = bridge.popup_tabs.get(&tab).cloned() else {
                return;
            };
            match bridge.popups.get_mut(&window) {
                Some(entry) if width.is_finite() && height.is_finite() => {
                    entry.size = (width as f32, height as f32);
                    entry.sized = true;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.signal.emit(HostTopics::EXTENSIONS);
        }
    }
}

static EXTENSIONS_LOAD_REPORTED: parking_lot::Mutex<std::collections::BTreeSet<String>> =
    parking_lot::Mutex::new(std::collections::BTreeSet::new());

static EXTENSIONS_KNOWN: parking_lot::Mutex<
    std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
> = parking_lot::Mutex::new(std::collections::BTreeMap::new());

const EXTENSION_DISABLE_REASONS: [(&str, &str); 9] = [
    ("user", "disabled_user"),
    ("permissions", "disabled_permissions"),
    ("corrupted", "disabled_corrupted"),
    ("developer", "disabled_developer"),
    ("unsupported", "disabled_unsupported"),
    ("policy", "disabled_policy"),
    ("external", "disabled_external"),
    ("reload", "disabled_reload"),
    ("other", "disabled_other"),
];

const ICLOUD_PASSWORDS_IDS: [&str; 2] = [
    "pejdijmoenmkgeppbflobdenhhabjlaj",
    "mfbcdcnpokpoajjciilocoachedjkima",
];

pub const LOAD_HEALTH_DOC: &str = "extensions-load-health.json";
const LOAD_HEALTH_VERSION: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastLoad {
    pub dropped: u64,
    pub enabled: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadChange {
    pub dropped_new: u64,
    pub enabled_last_launch: i64,
}

impl Default for LoadChange {
    fn default() -> Self {
        load_change(None, 0)
    }
}

pub fn load_change(last: Option<LastLoad>, dropped: u64) -> LoadChange {
    match last {
        Some(last) => LoadChange {
            dropped_new: dropped.saturating_sub(last.dropped),
            enabled_last_launch: i64::try_from(last.enabled).unwrap_or(i64::MAX),
        },
        None => LoadChange {
            dropped_new: 0,
            enabled_last_launch: -1,
        },
    }
}

fn saved_count(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0 && number <= 9_007_199_254_740_991.0)
        .then_some(number as u64)
}

fn health_count(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

#[derive(Debug, Default, PartialEq)]
pub struct LastLoads {
    pub consent: Option<String>,
    pub loads: std::collections::BTreeMap<String, LastLoad>,
}

pub fn parse_last_loads(json: Option<&str>) -> LastLoads {
    let mut out = LastLoads::default();
    let Some(doc) = json.and_then(|json| serde_json::from_str::<Value>(json).ok()) else {
        return out;
    };
    let Some(fields) = doc.as_object() else {
        return out;
    };
    let version = match fields.get("version") {
        None => 0,
        Some(stamp) => match saved_count(Some(stamp)) {
            Some(version) => version,
            None => return out,
        },
    };
    if version > LOAD_HEALTH_VERSION {
        return out;
    }
    let consent = if version == 1 {
        None
    } else {
        fields.get("consent")
    };
    let Some(consent) = consent
        .and_then(Value::as_str)
        .filter(|consent| !consent.is_empty())
    else {
        return out;
    };
    out.consent = Some(consent.to_owned());
    if let Some(profiles) = fields.get("profiles").and_then(Value::as_object) {
        for (profile, value) in profiles {
            let (Some(dropped), Some(enabled)) = (
                saved_count(value.get("dropped")),
                saved_count(value.get("enabled")),
            ) else {
                continue;
            };
            out.loads
                .insert(profile.clone(), LastLoad { dropped, enabled });
        }
    }
    out
}

pub struct LoadHealthBook {
    path: std::path::PathBuf,
    saved: Option<LastLoads>,
}

impl LoadHealthBook {
    pub fn at(dir: &std::path::Path) -> LoadHealthBook {
        LoadHealthBook {
            path: dir.join(LOAD_HEALTH_DOC),
            saved: None,
        }
    }

    fn saved(&mut self) -> &mut LastLoads {
        let path = &self.path;
        self.saved
            .get_or_insert_with(|| parse_last_loads(std::fs::read_to_string(path).ok().as_deref()))
    }

    pub fn last_load(
        &mut self,
        profile: &str,
        consent: Option<&ardia_telemetry::Consent>,
        valid: bool,
    ) -> Option<LastLoad> {
        let consent = consent.filter(|_| valid)?;
        let saved = self.saved();
        (saved.consent.as_deref() == Some(consent.epoch()))
            .then(|| saved.loads.get(profile).copied())
            .flatten()
    }

    pub fn remember(
        &mut self,
        profile: &str,
        load: LastLoad,
        consent: Option<&ardia_telemetry::Consent>,
        valid: bool,
    ) {
        let Some(consent) = consent.filter(|_| valid) else {
            return;
        };
        let path = self.path.clone();
        let saved = self.saved();
        if saved.consent.as_deref() != Some(consent.epoch()) {
            saved.consent = Some(consent.epoch().to_owned());
            saved.loads.clear();
        }
        saved.loads.insert(profile.to_owned(), load);
        let profiles: serde_json::Map<String, Value> = saved
            .loads
            .iter()
            .map(|(profile, load)| {
                (
                    profile.clone(),
                    json!({"dropped": load.dropped, "enabled": load.enabled}),
                )
            })
            .collect();
        let doc = json!({"consent": consent.epoch(), "profiles": profiles, "version": LOAD_HEALTH_VERSION});
        if let Err(problem) = std::fs::write(&path, doc.to_string()) {
            log::debug!("the extensions load health baseline wasn't saved: {problem}");
        }
    }

    pub fn exchange(
        &mut self,
        profile: &str,
        health: &Value,
        consent: Option<&ardia_telemetry::Consent>,
        valid: bool,
    ) -> LoadChange {
        let dropped = health_count(health.get("dropped"));
        let enabled = health_count(health.get("enabled"));
        let change = load_change(self.last_load(profile, consent, valid), dropped);
        self.remember(profile, LastLoad { dropped, enabled }, consent, valid);
        change
    }
}

fn with_load_health<R>(dir: &std::path::Path, run: impl FnOnce(&mut LoadHealthBook) -> R) -> R {
    static BOOKS: parking_lot::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, LoadHealthBook>,
    > = parking_lot::Mutex::new(std::collections::BTreeMap::new());
    let mut books = BOOKS.lock();
    let book = books
        .entry(dir.to_path_buf())
        .or_insert_with(|| LoadHealthBook::at(dir));
    run(book)
}

fn note_extensions_loaded(
    health: &Value,
    default_profile: bool,
    change: LoadChange,
    consent: Option<&ardia_telemetry::Consent>,
) {
    let count = |value: Option<&Value>| health_count(value);
    let mut props = serde_json::Map::new();
    props.insert(
        "profile_kind".into(),
        json!(if default_profile { "default" } else { "other" }),
    );
    props.insert("dropped".into(), json!(count(health.get("dropped"))));
    props.insert("enabled".into(), json!(count(health.get("enabled"))));
    props.insert("dropped_new".into(), json!(change.dropped_new));
    props.insert(
        "enabled_last_launch".into(),
        json!(change.enabled_last_launch),
    );
    for (reason, field) in EXTENSION_DISABLE_REASONS {
        props.insert(
            field.into(),
            json!(count(health.pointer(&format!("/disabled/{reason}")))),
        );
    }
    ardia_telemetry::capture_for("extensions_loaded", props, consent);
}

fn note_extensions_installed(profile: &ProfileId, listed: &[ExtensionItem]) {
    let ids: std::collections::BTreeSet<String> =
        listed.iter().map(|item| item.id.clone()).collect();
    let before = EXTENSIONS_KNOWN
        .lock()
        .insert(profile.as_str().to_owned(), ids.clone());
    let Some(before) = before else {
        return;
    };
    for id in ids.difference(&before) {
        let mut props = serde_json::Map::new();
        if ICLOUD_PASSWORDS_IDS.contains(&id.as_str()) {
            props.insert("icloud_passwords".into(), json!(true));
            props.insert(
                "apple_helper_allowed".into(),
                json!(crate::webkit::passkeys::entitled()),
            );
        }
        ardia_telemetry::capture("extension_installed", props);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn a_crx_beside(root: &std::path::Path) -> std::path::PathBuf {
        let dropped = root.join("blocker.crx");
        std::fs::write(&dropped, b"Cr24 checked").unwrap();
        dropped
    }

    #[test]
    #[cfg(unix)]
    fn a_staging_folder_that_is_a_link_or_open_to_others_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let dropped = a_crx_beside(&root);
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        let linked = root.join("linked");
        std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
        assert!(
            stage_dropped_crx(&dropped, &linked, MAX_DROPPED_CRX).is_err(),
            "a linked staging folder was used"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

        let shared = root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o770)).unwrap();
        assert!(
            stage_dropped_crx(&dropped, &shared, MAX_DROPPED_CRX).is_err(),
            "a group-writable staging folder was used"
        );
        assert_eq!(std::fs::read_dir(&shared).unwrap().count(), 0);

        let fresh = root.join("fresh");
        let staged = stage_dropped_crx(&dropped, &fresh, MAX_DROPPED_CRX).unwrap();
        assert_eq!(std::fs::read(&staged.file).unwrap(), b"Cr24 checked");
        assert_eq!(
            std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_staging_folder_owned_by_someone_else_is_refused() {
        let me = unsafe { libc::geteuid() };
        assert!(private_staging_folder(me, 0o40700, me).is_ok());
        assert!(private_staging_folder(me + 1, 0o40700, me).is_err());
        assert!(private_staging_folder(me, 0o40701, me).is_err());
        assert!(private_staging_folder(me, 0o40750, me).is_err());
        let dir = tempfile::tempdir().unwrap();
        let dropped = a_crx_beside(&std::fs::canonicalize(dir.path()).unwrap());
        let problem = stage_dropped_crx(&dropped, std::path::Path::new("/usr"), 64)
            .err()
            .expect("a root-owned folder was used");
        assert!(problem.to_string().contains("someone else"), "{problem}");
    }

    #[test]
    #[cfg(unix)]
    fn launch_reclaim_removes_only_folders_it_staged_and_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let dropped = a_crx_beside(&root);
        let staging = root.join(DROPPED_CRX_FOLDER);
        let live = stage_dropped_crx(&dropped, &staging, MAX_DROPPED_CRX).unwrap();
        let abandoned = stage_dropped_crx(&dropped, &staging, MAX_DROPPED_CRX).unwrap();
        let abandoned_folder = abandoned.folder.clone();
        std::mem::forget(abandoned);
        STAGED_THIS_RUN
            .lock()
            .remove(abandoned_folder.file_name().unwrap().to_str().unwrap());
        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let unknown_folder = staging.join("someone-elses");
        std::fs::create_dir(&unknown_folder).unwrap();
        std::fs::write(unknown_folder.join("extension.crx"), b"theirs").unwrap();
        let unmarked = staging.join(format!("{STAGING_PREFIX}{}", "0".repeat(32)));
        std::fs::create_dir(&unmarked).unwrap();
        std::fs::write(unmarked.join("extension.crx"), b"no marker").unwrap();
        let crowded = staging.join(format!("{STAGING_PREFIX}{}", "1".repeat(32)));
        std::fs::create_dir(&crowded).unwrap();
        std::fs::write(crowded.join(STAGING_MARKER), b"").unwrap();
        std::fs::write(crowded.join("notes.txt"), b"not ours").unwrap();
        let linked = staging.join(format!("{STAGING_PREFIX}{}", "2".repeat(32)));
        std::os::unix::fs::symlink(&outside, &linked).unwrap();
        std::fs::write(staging.join("loose.txt"), b"loose").unwrap();
        assert_eq!(reclaim_dropped_crx_staging(&staging).unwrap(), 1);
        assert!(
            !abandoned_folder.exists(),
            "the abandoned staged drop is reclaimed"
        );
        assert!(unknown_folder.join("extension.crx").exists());
        assert!(unmarked.join("extension.crx").exists());
        assert!(crowded.join("notes.txt").exists());
        assert!(std::fs::symlink_metadata(&linked).is_ok());
        assert!(staging.join("loose.txt").exists());
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(
            std::fs::read(&live.file).unwrap(),
            b"Cr24 checked",
            "a drop staged in this run is kept"
        );
        let folder = live.folder.clone();
        drop(live);
        assert!(!folder.exists());
        assert_eq!(
            reclaim_dropped_crx_staging(&root.join("missing")).unwrap(),
            0
        );
        let linked_root = root.join("linked");
        std::os::unix::fs::symlink(&outside, &linked_root).unwrap();
        assert!(reclaim_dropped_crx_staging(&linked_root).is_err());
        assert!(outside.join("keep.txt").exists());
    }

    #[test]
    #[cfg(unix)]
    fn clean_up_never_unlinks_a_file_that_appeared_after_it_listed_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let staging = root.join(DROPPED_CRX_FOLDER);
        let staged = stage_dropped_crx(&a_crx_beside(&root), &staging, MAX_DROPPED_CRX).unwrap();
        let folder = staged.folder.clone();
        std::mem::forget(staged);
        STAGED_THIS_RUN
            .lock()
            .remove(folder.file_name().unwrap().to_str().unwrap());
        std::fs::remove_file(folder.join(STAGED_CRX_NAME)).unwrap();
        let late = folder.join(STAGED_CRX_NAME);
        let planted = late.clone();
        AFTER_STAGING_LISTED.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::write(&planted, b"appeared later").unwrap();
            }));
        });
        let reclaimed = reclaim_dropped_crx_staging(&staging);
        AFTER_STAGING_LISTED.with(|hook| hook.borrow_mut().take());
        assert_eq!(reclaimed.unwrap(), 0, "a folder that changed isn't counted");
        assert_eq!(
            std::fs::read(&late).unwrap(),
            b"appeared later",
            "the late file is left alone"
        );
    }

    type SeenInstalls = Arc<parking_lot::Mutex<Vec<(String, Vec<u8>)>>>;

    fn dropping_app(
        root: &std::path::Path,
    ) -> (
        Arc<AppCoordinator>,
        Arc<ardia_engine::MockBrowserEngine>,
        SeenInstalls,
    ) {
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(Default::default()),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch("crx-staging"),
        ));
        let engine = Arc::new(ardia_engine::MockBrowserEngine::started());
        let seen = SeenInstalls::default();
        let saw = seen.clone();
        engine.set_service_handler("ac_extensions_install_crx", move |_, args| {
            let path = args["path"].as_str().unwrap_or_default().to_owned();
            let bytes = std::fs::read(&path).unwrap_or_default();
            saw.lock().push((path, bytes));
            Ok(json!({"id": "abcdefghijklmnopabcdefghijklmnop"}))
        });
        let shared: Arc<dyn ardia_engine::BrowserEngine> = engine.clone();
        let app = AppCoordinator::new(
            store,
            shared,
            crate::CoordinatorConfig {
                data_dir: Some(root.to_path_buf()),
                ..crate::CoordinatorConfig::default()
            },
        );
        app.start();
        app.pump();
        (app, engine, seen)
    }

    fn installs(engine: &ardia_engine::MockBrowserEngine) -> usize {
        engine
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(
                    call,
                    ardia_engine::mock::MockCall::Service { name, .. }
                        if name == "ac_extensions_install_crx"
                )
            })
            .count()
    }

    fn pump_until(app: &AppCoordinator, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() && std::time::Instant::now() < deadline {
            app.pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.pump();
    }

    #[test]
    #[cfg(unix)]
    fn a_dropped_crx_is_staged_off_the_calling_thread_then_installed_from_the_staged_copy() {
        use std::os::unix::fs::DirBuilderExt;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let dropped = a_crx_beside(&root);
        let staging = root.join(DROPPED_CRX_FOLDER);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging)
            .unwrap();
        let abandoned = staging.join(format!("{STAGING_PREFIX}{}", "a".repeat(32)));
        std::fs::create_dir(&abandoned).unwrap();
        std::fs::write(abandoned.join(STAGING_MARKER), b"").unwrap();
        std::fs::write(abandoned.join("extension.crx"), b"left").unwrap();
        let (app, engine, seen) = dropping_app(&root);
        pump_until(&app, || !abandoned.exists());
        assert!(
            !abandoned.exists(),
            "a launch reclaims what a quit left staged"
        );
        let window = app.focused_window().expect("a window");
        app.install_dropped_crx(&window, dropped.to_str().unwrap());
        assert_eq!(
            installs(&engine),
            0,
            "the copy runs on a worker, so nothing is installed before the caller returns"
        );
        pump_until(&app, || installs(&engine) > 0);
        let seen = seen.lock().clone();
        assert_eq!(seen.len(), 1);
        assert!(std::path::Path::new(&seen[0].0).starts_with(&staging));
        assert_eq!(seen[0].1, b"Cr24 checked");
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "the staged copy goes once the install replies"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_dropped_crx_is_copied_from_the_file_that_was_checked_into_a_private_folder() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let dropped = root.join("blocker.crx");
        std::fs::write(&dropped, b"Cr24 checked").unwrap();
        let staging = root.join("staging");
        let staged = stage_dropped_crx(&dropped, &staging, MAX_DROPPED_CRX).unwrap();
        std::fs::write(&dropped, b"swapped after the check").unwrap();
        assert_eq!(std::fs::read(&staged.file).unwrap(), b"Cr24 checked");
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&staged.folder), 0o700);
        assert_eq!(mode(&staged.file), 0o600);
        let folder = staged.folder.clone();
        drop(staged);
        assert!(
            !folder.exists(),
            "the staged copy goes once the install is done"
        );

        let fifo = root.join("pipe.crx");
        let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (done, finished) = std::sync::mpsc::channel();
        let (fifo_path, fifo_staging) = (fifo, staging.clone());
        std::thread::spawn(move || {
            let _ =
                done.send(stage_dropped_crx(&fifo_path, &fifo_staging, MAX_DROPPED_CRX).is_err());
        });
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(true),
            "a FIFO is refused at once"
        );
        std::fs::create_dir(root.join("folder.crx")).unwrap();
        let big = std::fs::File::create(root.join("big.crx")).unwrap();
        big.set_len(65).unwrap();
        std::fs::write(root.join("page.html"), b"<p>").unwrap();
        for refused in [
            root.join("folder.crx"),
            root.join("big.crx"),
            root.join("missing.crx"),
            root.join("page.html"),
            std::path::PathBuf::from("relative.crx"),
        ] {
            assert!(
                stage_dropped_crx(&refused, &staging, 64).is_err(),
                "{refused:?} was staged"
            );
        }
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "a refused drop leaves nothing staged"
        );
    }

    #[test]
    fn a_launch_reports_drops_since_the_last_one_in_its_consent_period_and_what_was_on_then() {
        let dir = tempfile::tempdir().expect("dir");
        let period = ardia_telemetry::Consent::from_epoch("load-health-a");
        let first = json!({"dropped": 3, "enabled": 0});
        let mut book = LoadHealthBook::at(dir.path());
        assert_eq!(
            book.exchange("", &first, period.as_ref(), true),
            LoadChange {
                dropped_new: 0,
                enabled_last_launch: -1
            }
        );
        let mut next_launch = LoadHealthBook::at(dir.path());
        assert_eq!(
            next_launch.exchange(
                "",
                &json!({"dropped": 3, "enabled": 2}),
                period.as_ref(),
                true
            ),
            LoadChange {
                dropped_new: 0,
                enabled_last_launch: 0
            }
        );
        let mut moved = LoadHealthBook::at(dir.path());
        assert_eq!(
            moved.exchange(
                "",
                &json!({"dropped": 7, "enabled": 0}),
                period.as_ref(),
                true
            ),
            LoadChange {
                dropped_new: 4,
                enabled_last_launch: 2
            }
        );
        assert_eq!(
            moved.exchange(
                "other",
                &json!({"dropped": 1, "enabled": 1}),
                period.as_ref(),
                true
            ),
            LoadChange::default()
        );
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(LOAD_HEALTH_DOC)).expect("saved"),
        )
        .expect("json");
        assert_eq!(saved["version"], 2);
        assert_eq!(saved["consent"], "load-health-a");
        assert_eq!(saved["profiles"][""], json!({"dropped": 7, "enabled": 0}));
    }

    #[test]
    fn the_baseline_never_crosses_a_consent_period() {
        let dir = tempfile::tempdir().expect("dir");
        let shared = ardia_telemetry::Consent::from_epoch("load-health-b");
        let later = ardia_telemetry::Consent::from_epoch("load-health-c");
        LoadHealthBook::at(dir.path()).exchange(
            "",
            &json!({"dropped": 2, "enabled": 5}),
            shared.as_ref(),
            true,
        );
        assert_eq!(
            LoadHealthBook::at(dir.path()).exchange(
                "",
                &json!({"dropped": 9, "enabled": 0}),
                None,
                false
            ),
            LoadChange::default()
        );
        assert_eq!(
            LoadHealthBook::at(dir.path()).last_load("", shared.as_ref(), true),
            Some(LastLoad {
                dropped: 2,
                enabled: 5
            }),
            "a launch with sharing off leaves the shared baseline alone"
        );
        assert_eq!(
            LoadHealthBook::at(dir.path()).last_load("", shared.as_ref(), false),
            None,
            "a load whose period ended before it answered reads no baseline"
        );
        assert_eq!(
            LoadHealthBook::at(dir.path()).exchange(
                "",
                &json!({"dropped": 9, "enabled": 0}),
                later.as_ref(),
                true
            ),
            LoadChange::default()
        );
        assert_eq!(
            LoadHealthBook::at(dir.path()).last_load("", shared.as_ref(), true),
            None
        );
    }

    #[test]
    fn saved_baselines_parse_only_in_their_own_versions_and_shapes() {
        assert_eq!(parse_last_loads(None), LastLoads::default());
        assert_eq!(parse_last_loads(Some("not json")), LastLoads::default());
        let v1 =
            r#"{"version": 1, "profiles": {"": {"dropped": 1, "enabled": 1}}, "consent": "x"}"#;
        assert_eq!(parse_last_loads(Some(v1)), LastLoads::default());
        let newer = r#"{"version": 3, "consent": "x", "profiles": {}}"#;
        assert_eq!(parse_last_loads(Some(newer)), LastLoads::default());
        let v2 = r#"{"version": 2, "consent": "x", "profiles": {"": {"dropped": 1, "enabled": 4}, "bad": {"dropped": -1, "enabled": 1}, "half": {"dropped": 1.5, "enabled": 1}}}"#;
        let parsed = parse_last_loads(Some(v2));
        assert_eq!(parsed.consent.as_deref(), Some("x"));
        assert_eq!(
            parsed.loads.into_iter().collect::<Vec<_>>(),
            vec![(
                "".to_owned(),
                LastLoad {
                    dropped: 1,
                    enabled: 4
                }
            )]
        );
    }

    #[test]
    fn lists_parse_leniently_and_keep_private_windows_to_allowed_extensions() {
        let reply = json!({"extensions": [
            {"id": "a", "name": "Alpha", "enabled": true, "pinned": true, "pinnedIndex": 2, "incognito": true,
             "icon": "data:image/png;base64,iVBORw0KGgo="},
            {"id": "b", "enabled": false, "pinned": "yes"},
            {"name": "no id"},
            "garbage"
        ]});
        let all = parse_list(&reply, false);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "Alpha");
        assert_eq!(all[0].pinned_index, Some(2));
        assert!(all[0].icon.is_some());
        assert_eq!(all[1].name, "b");
        assert!(!all[1].pinned);
        assert_eq!(parse_list(&reply, true).len(), 1);
        assert!(parse_list(&json!("nonsense"), false).is_empty());
    }

    #[test]
    fn action_states_add_badges_titles_and_popups() {
        let items = vec![ExtensionItem {
            id: "a".into(),
            name: "Alpha".into(),
            ..ExtensionItem::default()
        }];
        let mut states = ExtensionActionStates::new();
        states.insert(
            "a".into(),
            ardia_engine::ExtensionActionState {
                title: "Alpha on this page".into(),
                badge_text: "12345".into(),
                popup: Some(json!("chrome-extension://a/popup.html")),
                ..Default::default()
            },
        );
        let merged = with_action_states(&items, &states);
        assert_eq!(merged[0].badge, "1234");
        assert_eq!(merged[0].tooltip(), "Alpha on this page");
        assert_eq!(
            popup_url(&states, "a").as_deref(),
            Some("chrome-extension://a/popup.html")
        );
        states.get_mut("a").unwrap().popup = Some(json!("javascript:alert(1)"));
        assert_eq!(popup_url(&states, "a"), None);
    }
}
