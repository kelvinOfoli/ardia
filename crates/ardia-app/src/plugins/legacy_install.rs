#[cfg(unix)]
use std::ffi::{CStr, CString};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::programs::LEASES;

pub const KNOWN_ROOTS: [&str; 1] = ["Library/Application Support/Ardia/CLI"];
pub const LOCK: &str = ".lock";
pub const CLI_HOME_KEY: &str = "cliHome";
const MAX_COMPONENT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacySpec {
    pub program: String,
    pub root: String,
    pub current: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyInstall {
    pub owner: String,
    pub program: String,
    pub base: PathBuf,
    pub relative: String,
    pub current: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Adoption {
    #[default]
    None,
    Adopted,
    Already,
    Failed,
    Busy,
}

pub fn is_component(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_COMPONENT
        && text != "."
        && text != ".."
        && !text.contains('/')
        && !text.contains('\0')
}

pub fn is_known_root(root: &str) -> bool {
    KNOWN_ROOTS.contains(&root) && root.split('/').all(is_component)
}

pub fn parse_spec(value: &Value, reserved: &[String]) -> Option<LegacySpec> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let spec = LegacySpec {
        program: text("program")?,
        root: text("root")?,
        current: text("current")?,
    };
    (reserved.contains(&spec.program) && is_known_root(&spec.root) && is_component(&spec.current))
        .then_some(spec)
}

pub fn is_legacy_version(name: &str) -> bool {
    if !is_component(name) {
        return false;
    }
    let name = name.strip_suffix(".partial").unwrap_or(name);
    let (core, pre) = match name.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (name, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let numbers: Vec<&str> = core.split('.').collect();
    let core_ok = numbers.len() == 3 && numbers.iter().all(|n| digits(n));
    let pre_ok = pre.is_none_or(|pre| {
        pre.split_once('.').is_some_and(|(word, n)| {
            !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()) && digits(n)
        })
    });
    core_ok && pre_ok
}

impl LegacyInstall {
    pub fn folder(&self) -> PathBuf {
        if self.relative.is_empty() {
            self.base.clone()
        } else {
            self.base.join(&self.relative)
        }
    }

    pub fn launcher(&self) -> PathBuf {
        self.folder()
            .join(&self.current)
            .join("bin")
            .join(&self.program)
    }
}

pub fn resolve(
    owner: &str,
    spec: &LegacySpec,
    home: Option<&Path>,
    isolated: bool,
    cli_home: Option<&str>,
) -> Option<LegacyInstall> {
    let (base, relative) = if isolated {
        let base = PathBuf::from(cli_home?);
        (base.is_absolute().then_some(base)?, String::new())
    } else {
        (home?.to_path_buf(), spec.root.clone())
    };
    Some(LegacyInstall {
        owner: owner.to_owned(),
        program: spec.program.clone(),
        base,
        relative,
        current: spec.current.clone(),
    })
}

#[cfg(unix)]
fn c_name(name: &str) -> Option<CString> {
    CString::new(name).ok()
}

#[cfg(unix)]
fn open_dir_at(parent: RawFd, name: &str, follow: bool) -> Option<OwnedFd> {
    let name = c_name(name)?;
    let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    if !follow {
        flags |= libc::O_NOFOLLOW;
    }
    let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn stat_fd(fd: RawFd) -> Option<libc::stat> {
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(fd, &mut info) } == 0).then_some(info)
}

#[cfg(unix)]
fn stat_at(dir: RawFd, name: &str) -> Option<libc::stat> {
    let name = c_name(name)?;
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstatat(dir, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) } == 0)
        .then_some(info)
}

#[cfg(unix)]
fn is_type(info: &libc::stat, kind: libc::mode_t) -> bool {
    info.st_mode & libc::S_IFMT == kind
}

#[cfg(unix)]
fn owned_folder_at(parent: RawFd, name: &str) -> Option<OwnedFd> {
    let fd = open_dir_at(parent, name, false)?;
    let info = stat_fd(fd.as_raw_fd())?;
    (is_type(&info, libc::S_IFDIR) && info.st_uid == unsafe { libc::geteuid() }).then_some(fd)
}

#[cfg(unix)]
fn open_path(path: &Path) -> Option<OwnedFd> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
pub fn open_root(entry: &LegacyInstall) -> Option<OwnedFd> {
    if !entry.base.is_absolute() {
        return None;
    }
    if entry.relative.is_empty() {
        let parent = open_path(entry.base.parent()?)?;
        let name = entry.base.file_name()?.to_str()?;
        return owned_folder_at(parent.as_raw_fd(), name);
    }
    let mut fd = open_path(&entry.base)?;
    for part in entry.relative.split('/') {
        if !is_component(part) {
            return None;
        }
        fd = owned_folder_at(fd.as_raw_fd(), part)?;
    }
    Some(fd)
}

#[cfg(unix)]
fn link_target_at(dir: RawFd, name: &str) -> Option<String> {
    let name = c_name(name)?;
    let mut buffer = vec![0u8; libc::PATH_MAX as usize + 1];
    let count = unsafe {
        libc::readlinkat(
            dir,
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            libc::PATH_MAX as usize,
        )
    };
    if count <= 0 {
        return None;
    }
    buffer.truncate(count as usize);
    String::from_utf8(buffer).ok()
}

#[cfg(unix)]
fn launcher_is_file_at(root: RawFd, version: &str, program: &str) -> bool {
    let Some(folder) = owned_folder_at(root, version) else {
        return false;
    };
    let Some(bin) = owned_folder_at(folder.as_raw_fd(), "bin") else {
        return false;
    };
    stat_at(bin.as_raw_fd(), program).is_some_and(|info| is_type(&info, libc::S_IFREG))
}

#[cfg(unix)]
pub fn installed(entry: &LegacyInstall) -> bool {
    let Some(root) = open_root(entry) else {
        return false;
    };
    link_target_at(root.as_raw_fd(), &entry.current).is_some_and(|target| {
        is_legacy_version(&target) && launcher_is_file_at(root.as_raw_fd(), &target, &entry.program)
    })
}

#[cfg(unix)]
pub struct Held {
    root: Option<OwnedFd>,
    lock: Option<OwnedFd>,
    pub outcome: Adoption,
}

#[cfg(not(unix))]
pub struct Held {
    pub outcome: Adoption,
}

#[cfg(not(unix))]
impl Held {
    pub fn held(&self) -> bool {
        false
    }
}

#[cfg(not(unix))]
pub fn installed(entry: &LegacyInstall) -> bool {
    let _ = entry;
    false
}

#[cfg(not(unix))]
pub fn lock(entry: &LegacyInstall, managed: &Path) -> Held {
    let _ = (entry, managed);
    Held {
        outcome: Adoption::None,
    }
}

#[cfg(not(unix))]
pub fn adopt_locked(held: &Held, entry: &LegacyInstall, managed: &Path) -> Adoption {
    let _ = (held, entry, managed);
    Adoption::Failed
}

#[cfg(unix)]
impl Held {
    pub fn held(&self) -> bool {
        self.lock.is_some() && matches!(self.outcome, Adoption::Adopted | Adoption::Already)
    }
}

#[cfg(unix)]
pub fn lock(entry: &LegacyInstall, managed: &Path) -> Held {
    let Some(root) = open_root(entry) else {
        return Held {
            root: None,
            lock: None,
            outcome: Adoption::None,
        };
    };
    let held = |lock: Option<OwnedFd>, outcome| Held {
        root: None,
        lock,
        outcome,
    };
    let Some(name) = c_name(LOCK) else {
        return held(None, Adoption::Failed);
    };
    let fd = unsafe {
        libc::openat(
            root.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o644 as libc::c_uint,
        )
    };
    if fd < 0 {
        return held(None, Adoption::Failed);
    }
    let lock = unsafe { OwnedFd::from_raw_fd(fd) };
    let owned = stat_fd(fd).is_some_and(|info| {
        is_type(&info, libc::S_IFREG) && info.st_uid == unsafe { libc::geteuid() }
    });
    if !owned {
        return held(Some(lock), Adoption::Failed);
    }
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let busy = std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK);
        return held(
            Some(lock),
            if busy {
                Adoption::Busy
            } else {
                Adoption::Failed
            },
        );
    }
    let outcome = match link_target_at(root.as_raw_fd(), &entry.current) {
        None => Adoption::None,
        Some(target) if Path::new(&target) == managed => Adoption::Already,
        Some(target)
            if is_legacy_version(&target)
                && launcher_is_file_at(root.as_raw_fd(), &target, &entry.program) =>
        {
            Adoption::Adopted
        }
        Some(_) => Adoption::None,
    };
    Held {
        root: Some(root),
        lock: Some(lock),
        outcome,
    }
}

#[cfg(unix)]
fn swap_link_at(dir: RawFd, name: &str, target: &Path) -> bool {
    if stat_at(dir, name).is_some_and(|info| !is_type(&info, libc::S_IFLNK)) {
        return false;
    }
    let temporary = format!(".{name}.{}-{}", std::process::id(), rand_tag());
    let (Some(temp), Some(final_name), Ok(target)) = (
        c_name(&temporary),
        c_name(name),
        CString::new(target.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    if unsafe { libc::symlinkat(target.as_ptr(), dir, temp.as_ptr()) } != 0 {
        return false;
    }
    if unsafe { libc::renameat(dir, temp.as_ptr(), dir, final_name.as_ptr()) } != 0 {
        unsafe { libc::unlinkat(dir, temp.as_ptr(), 0) };
        return false;
    }
    true
}

#[cfg(unix)]
fn rand_tag() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_owned()
}

#[cfg(unix)]
fn entries_at(dir: RawFd) -> Vec<String> {
    let copy = unsafe { libc::dup(dir) };
    if copy < 0 {
        return Vec::new();
    }
    let stream = unsafe { libc::fdopendir(copy) };
    if stream.is_null() {
        unsafe { libc::close(copy) };
        return Vec::new();
    }
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if let Ok(name) = name.to_str()
            && name != "."
            && name != ".."
        {
            names.push(name.to_owned());
        }
    }
    unsafe { libc::closedir(stream) };
    names
}

#[cfg(unix)]
fn process_started(pid: i32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        (read == size).then_some(info.pbi_start_tvsec)
    }
    #[cfg(not(target_os = "macos"))]
    {
        (unsafe { libc::kill(pid, 0) } == 0).then_some(0)
    }
}

#[cfg(unix)]
fn leased_at(root: RawFd, version: &str) -> bool {
    let Some(folder) = owned_folder_at(root, version) else {
        return false;
    };
    let Some(leases) = owned_folder_at(folder.as_raw_fd(), LEASES) else {
        return false;
    };
    let mut live = false;
    for name in entries_at(leases.as_raw_fd()) {
        let Some(pid) = name.parse::<i32>().ok().filter(|p| *p > 0) else {
            continue;
        };
        let Some(info) = stat_at(leases.as_raw_fd(), &name).filter(|i| is_type(i, libc::S_IFREG))
        else {
            continue;
        };
        let written = u64::try_from(info.st_mtime).unwrap_or(0);
        if process_started(pid).is_some_and(|started| started <= written) {
            live = true;
        } else if let Some(name) = c_name(&name) {
            unsafe { libc::unlinkat(leases.as_raw_fd(), name.as_ptr(), 0) };
        }
    }
    live
}

#[cfg(unix)]
fn remove_tree_at(parent: RawFd, name: &str) {
    if let Some(folder) = owned_folder_at(parent, name) {
        for entry in entries_at(folder.as_raw_fd()) {
            match stat_at(folder.as_raw_fd(), &entry) {
                Some(info) if is_type(&info, libc::S_IFDIR) => {
                    remove_tree_at(folder.as_raw_fd(), &entry)
                }
                Some(_) => {
                    if let Some(entry) = c_name(&entry) {
                        unsafe { libc::unlinkat(folder.as_raw_fd(), entry.as_ptr(), 0) };
                    }
                }
                None => {}
            }
        }
    }
    if let Some(name) = c_name(name) {
        unsafe { libc::unlinkat(parent, name.as_ptr(), libc::AT_REMOVEDIR) };
    }
}

#[cfg(unix)]
pub fn adopt_locked(held: &Held, entry: &LegacyInstall, managed: &Path) -> Adoption {
    let Some(root) = held.root.as_ref().filter(|_| held.held()) else {
        return Adoption::Failed;
    };
    let root = root.as_raw_fd();
    let Some(target) = link_target_at(root, &entry.current) else {
        return Adoption::Failed;
    };
    let mut outcome = Adoption::Already;
    if Path::new(&target) != managed {
        if !is_legacy_version(&target) || !launcher_is_file_at(root, &target, &entry.program) {
            return Adoption::Failed;
        }
        if !swap_link_at(root, &entry.current, managed)
            || link_target_at(root, &entry.current)
                .as_deref()
                .map(Path::new)
                != Some(managed)
        {
            return Adoption::Failed;
        }
        outcome = Adoption::Adopted;
    }
    for name in entries_at(root)
        .into_iter()
        .filter(|n| is_legacy_version(n))
    {
        if owned_folder_at(root, &name).is_none()
            || !launcher_is_file_at(root, &name, &entry.program)
            || leased_at(root, &name)
        {
            continue;
        }
        let trash = format!(".trash-{}-{}", std::process::id(), rand_tag());
        let (Some(from), Some(to)) = (c_name(&name), c_name(&trash)) else {
            continue;
        };
        if unsafe { libc::renameat(root, from.as_ptr(), root, to.as_ptr()) } != 0 {
            continue;
        }
        remove_tree_at(root, &trash);
    }
    outcome
}

#[cfg(all(test, unix))]
mod tests;
