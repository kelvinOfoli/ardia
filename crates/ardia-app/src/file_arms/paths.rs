#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_NAME_BYTES: usize = 255;
#[cfg(unix)]
const LONGEST_PATH_BYTES: usize = libc::PATH_MAX as usize - 1;
#[cfg(unix)]
const SHORTEST_STAGED_NAME: usize = 16;

pub fn path_problem(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some("a path is a non-empty string".into());
    }
    if !value.starts_with('/') {
        return Some(format!("{} isn't an absolute path", clipped(value, 80)));
    }
    if value.contains(['\0', '\r', '\n']) {
        return Some("a path can't hold a NUL or a line break".into());
    }
    if value.len() > MAX_PATH_BYTES {
        return Some(format!("a path is at most {MAX_PATH_BYTES} bytes"));
    }
    if value.split('/').any(|part| part == "." || part == "..") {
        return Some("a path can't step through . or ..".into());
    }
    None
}

pub fn clipped(text: &str, units: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(units).collect::<Vec<u16>>())
}

fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\u{000A}' | '\u{000B}' | '\u{000C}' | '\u{000D}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

pub fn well_formed(value: &str) -> Result<String, &'static str> {
    if value.is_empty() {
        return Err("notAbsolute");
    }
    if value.contains('\0') || value.chars().any(is_newline) {
        return Err("badCharacters");
    }
    if !value.starts_with('/') {
        return Err("notAbsolute");
    }
    if value.len() > MAX_PATH_BYTES {
        return Err("tooLong");
    }
    if value.split('/').any(|part| part == "." || part == "..") {
        return Err("traversal");
    }
    let mut path = value;
    while path.len() > 1 && path.ends_with('/') {
        path = &path[..path.len() - 1];
    }
    Ok(path.to_owned())
}

pub fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(at) => path[..at].to_owned(),
    }
}

pub fn last_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.ends_with('/') {
        format!("{folder}{name}")
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(unix)]
fn c_path(path: &str) -> Option<CString> {
    CString::new(path).ok()
}

#[cfg(unix)]
fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

#[cfg(unix)]
fn lstat(path: &str) -> Result<libc::stat, i32> {
    let c = c_path(path).ok_or(libc::EINVAL)?;
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::lstat(c.as_ptr(), &mut info) } == 0 {
        Ok(info)
    } else {
        Err(errno())
    }
}

#[cfg(unix)]
fn stat(path: &str) -> Result<libc::stat, i32> {
    let c = c_path(path).ok_or(libc::EINVAL)?;
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::stat(c.as_ptr(), &mut info) } == 0 {
        Ok(info)
    } else {
        Err(errno())
    }
}

#[cfg(unix)]
fn kind(info: &libc::stat) -> libc::mode_t {
    info.st_mode & libc::S_IFMT
}

#[cfg(unix)]
fn is_link(info: &libc::stat) -> bool {
    kind(info) == libc::S_IFLNK
}

#[cfg(unix)]
fn is_dir(info: &libc::stat) -> bool {
    kind(info) == libc::S_IFDIR
}

#[cfg(unix)]
fn is_file(info: &libc::stat) -> bool {
    kind(info) == libc::S_IFREG
}

#[cfg(unix)]
fn accessible(path: &str, mode: libc::c_int) -> bool {
    c_path(path).is_some_and(|c| unsafe { libc::access(c.as_ptr(), mode) } == 0)
}

#[cfg(unix)]
pub fn resolved(path: &str) -> Option<String> {
    let c = c_path(path)?;
    let mut buffer = vec![0 as libc::c_char; libc::PATH_MAX as usize + 1];
    let made = unsafe { libc::realpath(c.as_ptr(), buffer.as_mut_ptr()) };
    if made.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) };
    Some(text.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn missing(path: &str) -> bool {
    matches!(lstat(path), Err(e) if e == libc::ENOENT)
}

pub fn fit_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\0')
}

pub fn safe_name(name: &str) -> String {
    let replaced: String = name
        .replace(['/', ':'], "_")
        .replace('\0', "")
        .chars()
        .map(|c| if is_newline(c) { ' ' } else { c })
        .collect();
    let trimmed = replaced
        .trim_matches(|c: char| c == ' ' || c == '\t' || (c.is_whitespace() && !is_newline(c)));
    let base = trimmed.trim_start_matches('.');
    let base = if base.is_empty() { "download" } else { base };
    fit_bytes(base, MAX_NAME_BYTES)
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => (&name[..at], &name[at + 1..]),
        _ => (name, ""),
    }
}

pub fn numbered(name: &str, n: u32) -> String {
    let (stem, ext) = split_extension(name);
    let mut tail = if ext.is_empty() {
        format!(" ({n})")
    } else {
        format!(" ({n}).{ext}")
    };
    if tail.len() >= MAX_NAME_BYTES {
        tail = format!(" ({n})");
    }
    let stem = if stem.len() + tail.len() > MAX_NAME_BYTES {
        fit_bytes(stem, MAX_NAME_BYTES - tail.len())
    } else {
        stem.to_owned()
    };
    format!("{stem}{tail}")
}

#[cfg(unix)]
pub fn chosen_path(value: &str) -> Result<String, &'static str> {
    let path = well_formed(value)?;
    if lstat(&path).is_ok_and(|leaf| is_link(&leaf)) {
        return Err("symlink");
    }
    let Some(folder) = resolved(&parent_of(&path)) else {
        let e = errno();
        return Err(if e == libc::ENOENT || e == libc::ENOTDIR {
            "missing"
        } else {
            "unreadable"
        });
    };
    let canonical = join(&folder, &last_of(&path));
    let info = match lstat(&canonical) {
        Ok(info) => info,
        Err(e) => {
            return Err(if e == libc::ENOENT || e == libc::ENOTDIR {
                "missing"
            } else {
                "unreadable"
            });
        }
    };
    if is_link(&info) {
        return Err("symlink");
    }
    if is_dir(&info) {
        return Err("folderUpload");
    }
    if !is_file(&info) {
        return Err("notAFile");
    }
    if !accessible(&canonical, libc::R_OK) {
        return Err("unreadable");
    }
    Ok(canonical)
}

#[cfg(unix)]
pub fn download_target(value: &str) -> Result<(String, bool), &'static str> {
    let path = well_formed(value)?;
    let name = last_of(&path);
    if !valid_name(&name) {
        return Err("badName");
    }
    match lstat(&path) {
        Ok(info) => {
            if is_link(&info) {
                return Err("symlink");
            }
            if !is_dir(&info) {
                return Err("exists");
            }
            let Some(canonical) =
                resolved(&path).filter(|c| accessible(c, libc::W_OK | libc::X_OK))
            else {
                return Err("folderNotWritable");
            };
            return Ok((canonical, true));
        }
        Err(e) if e != libc::ENOENT => {
            return Err(if e == libc::ENOTDIR {
                "notAFolder"
            } else {
                "unreadable"
            });
        }
        Err(_) => {}
    }
    let Some(parent) = resolved(&parent_of(&path)) else {
        return Err("folderMissing");
    };
    if !stat(&parent).is_ok_and(|info| is_dir(&info)) {
        return Err("notAFolder");
    }
    if !accessible(&parent, libc::W_OK | libc::X_OK) {
        return Err("folderNotWritable");
    }
    let target = join(&parent, &name);
    if !missing(&target) {
        return Err("exists");
    }
    Ok((target, false))
}

#[cfg(unix)]
pub fn free_path_in(folder: &str, name: &str) -> Result<String, &'static str> {
    let safe = safe_name(name);
    let mut candidate = join(folder, &safe);
    let mut n = 1;
    while n < 100 && !missing(&candidate) {
        candidate = join(folder, &numbered(&safe, n));
        n += 1;
    }
    if missing(&candidate) {
        Ok(candidate)
    } else {
        Err("noFreeName")
    }
}

#[cfg(unix)]
fn still_free(target: &str) -> Result<(), &'static str> {
    let parent = parent_of(target);
    if resolved(&parent).as_deref() != Some(parent.as_str()) {
        return Err("folderChanged");
    }
    if !missing(target) {
        return Err("exists");
    }
    Ok(())
}

#[cfg(unix)]
fn open(path: &str, flags: libc::c_int) -> Option<OwnedFd> {
    let c = c_path(path)?;
    let fd = unsafe { libc::open(c.as_ptr(), flags | libc::O_CLOEXEC) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn open_at(dir: &OwnedFd, name: &str, flags: libc::c_int, mode: libc::c_uint) -> Option<OwnedFd> {
    let c = c_path(name)?;
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags | libc::O_CLOEXEC, mode) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn fstat(fd: &OwnedFd) -> Option<libc::stat> {
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(fd.as_raw_fd(), &mut info) } == 0).then_some(info)
}

#[cfg(unix)]
fn unlink_at(dir: &OwnedFd, name: &str) {
    if let Some(c) = c_path(name) {
        unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
    }
}

#[cfg(unix)]
pub fn make_dir(path: &str, mode: libc::mode_t) -> Result<(), i32> {
    let c = c_path(path).ok_or(libc::EINVAL)?;
    if unsafe { libc::mkdir(c.as_ptr(), mode) } == 0 {
        Ok(())
    } else {
        Err(errno())
    }
}

#[cfg(unix)]
pub fn remove_empty_dir(path: &str) {
    if let Some(c) = c_path(path) {
        unsafe { libc::rmdir(c.as_ptr()) };
    }
}

#[cfg(unix)]
pub fn private_folder(folder: &str) -> bool {
    let _ = std::fs::create_dir_all(parent_of(folder));
    if let Err(e) = make_dir(folder, 0o700)
        && e != libc::EEXIST
    {
        return false;
    }
    let Ok(info) = lstat(folder) else {
        return false;
    };
    if !is_dir(&info) || info.st_uid != unsafe { libc::geteuid() } {
        return false;
    }
    if info.st_mode & 0o077 != 0 {
        let Some(c) = c_path(folder) else {
            return false;
        };
        if unsafe { libc::chmod(c.as_ptr(), 0o700) } != 0 {
            return false;
        }
    }
    true
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::CStr;
    use std::os::fd::{AsRawFd, OwnedFd};

    pub type Flags = libc::copyfile_flags_t;
    pub const COPY_DATA: Flags = libc::COPYFILE_DATA;
    pub const COPY_ALL: Flags = libc::COPYFILE_DATA | libc::COPYFILE_STAT | libc::COPYFILE_XATTR;

    pub fn clone_at(from: &OwnedFd, dir: &OwnedFd, name: &CStr) -> bool {
        unsafe { libc::fclonefileat(from.as_raw_fd(), dir.as_raw_fd(), name.as_ptr(), 0) == 0 }
    }

    pub fn copy(from: &OwnedFd, to: &OwnedFd, flags: Flags) -> bool {
        unsafe {
            libc::fcopyfile(
                from.as_raw_fd(),
                to.as_raw_fd(),
                std::ptr::null_mut(),
                flags,
            ) == 0
        }
    }

    pub fn rename_excl(from_dir: i32, from: &CStr, to_dir: i32, to: &CStr) -> bool {
        unsafe {
            libc::renameatx_np(
                from_dir,
                from.as_ptr(),
                to_dir,
                to.as_ptr(),
                libc::RENAME_EXCL,
            ) == 0
        }
    }

    pub fn directory_path(fd: &OwnedFd) -> Option<String> {
        let mut buffer = vec![0u8; libc::PATH_MAX as usize];
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) } != 0 {
            return None;
        }
        let end = buffer.iter().position(|b| *b == 0)?;
        Some(String::from_utf8_lossy(&buffer[..end]).into_owned())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod sys {
    use std::ffi::CStr;
    use std::os::fd::OwnedFd;

    pub type Flags = u32;
    pub const COPY_DATA: Flags = 0;
    pub const COPY_ALL: Flags = 0;

    pub fn clone_at(_: &OwnedFd, _: &OwnedFd, _: &CStr) -> bool {
        false
    }

    pub fn copy(_: &OwnedFd, _: &OwnedFd, _: Flags) -> bool {
        false
    }

    pub fn rename_excl(_: i32, _: &CStr, _: i32, _: &CStr) -> bool {
        false
    }

    pub fn directory_path(_: &OwnedFd) -> Option<String> {
        None
    }
}

#[cfg(unix)]
fn clone_or_copy(from: &OwnedFd, dir: &OwnedFd, name: &str) -> bool {
    let Some(c) = c_path(name) else {
        return false;
    };
    sys::clone_at(from, dir, &c) || copy_into(from, dir, name, sys::COPY_DATA)
}

#[cfg(unix)]
fn copy_into(from: &OwnedFd, dir: &OwnedFd, name: &str, flags: sys::Flags) -> bool {
    let Some(to) = open_at(
        dir,
        name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
        0o600,
    ) else {
        return false;
    };
    if !sys::copy(from, &to, flags) {
        drop(to);
        unlink_at(dir, name);
        return false;
    }
    true
}

#[cfg(unix)]
pub fn stage_upload(canonical: &str, dir: &str) -> Result<String, &'static str> {
    if let Err(e) = make_dir(dir, 0o700)
        && e != libc::EEXIST
    {
        return Err("stagingFailed");
    }
    let folder =
        open(dir, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW).ok_or("stagingFailed")?;
    let folder_info = fstat(&folder).ok_or("stagingFailed")?;
    if folder_info.st_uid != unsafe { libc::geteuid() } || folder_info.st_mode & 0o077 != 0 {
        return Err("stagingFailed");
    }
    let Some(from) = open(
        canonical,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
    ) else {
        return Err(if errno() == libc::ELOOP {
            "symlink"
        } else {
            "unreadable"
        });
    };
    let info = fstat(&from).ok_or("unreadable")?;
    if !is_file(&info) {
        return Err("notAFile");
    }
    let name = last_of(canonical);
    if !valid_name(&name) {
        return Err("badName");
    }
    if !clone_or_copy(&from, &folder, &name) {
        return Err("stagingFailed");
    }
    Ok(join(dir, &name))
}

#[cfg(unix)]
fn fit_name(name: &str, budget: usize) -> String {
    if name.len() <= budget {
        return name.to_owned();
    }
    let (stem, ext) = split_extension(name);
    if !ext.is_empty() && !stem.is_empty() && ext.len() + 2 <= budget {
        return format!("{}.{ext}", fit_bytes(stem, budget - ext.len() - 1));
    }
    fit_bytes(name, budget)
}

#[cfg(unix)]
fn make_temporary_folder(pattern: &str) -> Option<String> {
    let mut buffer = CString::new(pattern).ok()?.into_bytes_with_nul();
    let made = unsafe { libc::mkdtemp(buffer.as_mut_ptr().cast()) };
    if made.is_null() {
        return None;
    }
    buffer.pop();
    String::from_utf8(buffer).ok()
}

#[cfg(unix)]
pub fn plan_staging(
    folder: &str,
    tag: &str,
    name: &str,
    fallback_root: Option<&str>,
) -> Result<(String, String), &'static str> {
    let mut patterns = vec![
        join(folder, &format!(".ardia-arm-{tag}-XXXXXX")),
        join(folder, ".ardia-XXXXXX"),
    ];
    if let Some(root) = fallback_root.filter(|r| !r.is_empty()) {
        patterns.push(join(root, &format!("{tag}-XXXXXX")));
    }
    let safe = safe_name(name);
    let mut chosen = None;
    'passes: for pass in 0..2 {
        for pattern in &patterns {
            let used = pattern.len() + 1;
            if used >= LONGEST_PATH_BYTES {
                continue;
            }
            let budget = (LONGEST_PATH_BYTES - used).min(MAX_NAME_BYTES);
            let fits = if pass == 0 {
                budget >= safe.len()
            } else {
                budget >= SHORTEST_STAGED_NAME
            };
            if fits {
                chosen = Some((pattern.clone(), fit_name(&safe, budget)));
                break 'passes;
            }
        }
    }
    let (pattern, fitted) = chosen.ok_or("tooLong")?;
    let made = make_temporary_folder(&pattern).ok_or("folderNotWritable")?;
    Ok((made, fitted))
}

#[cfg(unix)]
fn random_suffix() -> String {
    let (a, b) = (crate::posix::random_u32(), crate::posix::random_u32());
    format!("{a:08x}{b:08x}")
}

#[cfg(unix)]
fn rename_excl(
    from_dir: libc::c_int,
    from: &str,
    to_dir: libc::c_int,
    to: &str,
) -> Result<(), i32> {
    let (Some(from), Some(to)) = (c_path(from), c_path(to)) else {
        return Err(libc::EINVAL);
    };
    if sys::rename_excl(from_dir, &from, to_dir, &to) {
        Ok(())
    } else {
        Err(errno())
    }
}

#[cfg(unix)]
fn remove_if_same(path: &str, device: libc::dev_t, inode: libc::ino_t) -> (bool, Option<String>) {
    let removing = join(
        &parent_of(path),
        &format!(".ardia-removing-{}", random_suffix()),
    );
    if rename_excl(libc::AT_FDCWD, path, libc::AT_FDCWD, &removing).is_err() {
        return (false, None);
    }
    if let Ok(taken) = lstat(&removing)
        && taken.st_dev == device
        && taken.st_ino == inode
        && std::fs::remove_file(&removing).is_ok()
    {
        return (true, None);
    }
    if rename_excl(libc::AT_FDCWD, &removing, libc::AT_FDCWD, path).is_err() {
        return (false, Some(removing));
    }
    (false, None)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    pub ok: bool,
    pub path: String,
    pub bytes: u64,
    pub reason: Option<String>,
    pub recovery_path: Option<String>,
    pub source_left: bool,
}

#[cfg(not(unix))]
mod unsupported {
    use super::Placed;

    const REASON: &str = "unsupported";

    pub fn resolved(path: &str) -> Option<String> {
        let _ = path;
        None
    }

    pub fn chosen_path(value: &str) -> Result<String, &'static str> {
        let _ = value;
        Err(REASON)
    }

    pub fn download_target(value: &str) -> Result<(String, bool), &'static str> {
        let _ = value;
        Err(REASON)
    }

    pub fn free_path_in(folder: &str, name: &str) -> Result<String, &'static str> {
        let _ = (folder, name);
        Err(REASON)
    }

    pub fn make_dir(path: &str, mode: u32) -> Result<(), i32> {
        let _ = (path, mode);
        Err(libc::ENOSYS)
    }

    pub fn remove_empty_dir(path: &str) {
        let _ = std::fs::remove_dir(path);
    }

    pub fn private_folder(folder: &str) -> bool {
        let _ = folder;
        false
    }

    pub fn stage_upload(canonical: &str, dir: &str) -> Result<String, &'static str> {
        let _ = (canonical, dir);
        Err(REASON)
    }

    pub fn plan_staging(
        folder: &str,
        tag: &str,
        name: &str,
        fallback_root: Option<&str>,
    ) -> Result<(String, String), &'static str> {
        let _ = (folder, tag, name, fallback_root);
        Err(REASON)
    }

    pub fn place_file(source: &str, target: &str) -> Placed {
        let _ = (source, target);
        Placed::failure(REASON)
    }
}

#[cfg(not(unix))]
pub use unsupported::*;

impl Placed {
    fn failure(reason: &str) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::default()
        }
    }

    #[cfg(unix)]
    fn recovering(reason: &str, recovery: String) -> Self {
        Self {
            reason: Some(reason.into()),
            recovery_path: Some(recovery),
            ..Self::default()
        }
    }

    #[cfg(unix)]
    fn landed(target: &str, bytes: u64) -> Self {
        Self {
            ok: true,
            path: target.to_owned(),
            bytes,
            ..Self::default()
        }
    }
}

#[cfg(unix)]
pub fn place_file(source: &str, target: &str) -> Placed {
    if let Err(reason) = well_formed(source).and_then(|_| well_formed(target)) {
        return Placed::failure(reason);
    }
    let Some(from) = open(source, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK) else {
        return Placed::failure(if errno() == libc::ELOOP {
            "symlink"
        } else {
            "sourceMissing"
        });
    };
    let Some(info) = fstat(&from) else {
        return Placed::failure("sourceMissing");
    };
    if !is_file(&info) {
        return Placed::failure("notAFile");
    }
    let bytes = info.st_size.max(0) as u64;
    if source == target {
        return Placed::landed(target, bytes);
    }
    let parent = parent_of(target);
    let name = last_of(target);
    if !valid_name(&name) {
        return Placed::failure("badName");
    }
    if let Err(reason) = still_free(target) {
        return Placed::failure(reason);
    }
    let Some(dir) = open(
        &parent,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
    ) else {
        return Placed::failure("folderChanged");
    };
    if sys::directory_path(&dir).as_deref() != Some(parent.as_str()) {
        return Placed::failure("folderChanged");
    }
    let temporary = format!(".ardia-placing-{}", random_suffix());
    let d = dir.as_raw_fd();
    match rename_excl(libc::AT_FDCWD, source, d, &temporary) {
        Ok(()) => {
            let c = c_path(&temporary);
            let mut moved: libc::stat = unsafe { std::mem::zeroed() };
            let same = c.is_some_and(|c| {
                (unsafe { libc::fstatat(d, c.as_ptr(), &mut moved, libc::AT_SYMLINK_NOFOLLOW) })
                    == 0
            }) && moved.st_dev == info.st_dev
                && moved.st_ino == info.st_ino;
            if !same {
                if rename_excl(d, &temporary, libc::AT_FDCWD, source).is_err() {
                    return Placed::recovering("sourceChanged", join(&parent, &temporary));
                }
                return Placed::failure("sourceChanged");
            }
            match rename_excl(d, &temporary, d, &name) {
                Ok(()) => Placed::landed(target, bytes),
                Err(failed) => {
                    let reason = if failed == libc::EEXIST {
                        "exists"
                    } else {
                        "moveFailed"
                    };
                    if rename_excl(d, &temporary, libc::AT_FDCWD, source).is_err() {
                        return Placed::recovering(reason, join(&parent, &temporary));
                    }
                    Placed::failure(reason)
                }
            }
        }
        Err(e) if e != libc::EXDEV => Placed::failure("moveFailed"),
        Err(_) => {
            if !copy_into(&from, &dir, &temporary, sys::COPY_ALL) {
                return Placed::failure("moveFailed");
            }
            if let Err(failed) = rename_excl(d, &temporary, d, &name) {
                unlink_at(&dir, &temporary);
                return Placed::failure(if failed == libc::EEXIST {
                    "exists"
                } else {
                    "moveFailed"
                });
            }
            let (removed, retained) = remove_if_same(source, info.st_dev, info.st_ino);
            let mut placed = Placed::landed(target, bytes);
            if !removed {
                placed.source_left = true;
                placed.recovery_path = retained;
            }
            placed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn text(path: &std::path::Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn path_problems_read_like_the_old_app() {
        assert_eq!(
            path_problem("relative.txt").as_deref(),
            Some("relative.txt isn't an absolute path")
        );
        assert_eq!(
            path_problem("/a/../b").as_deref(),
            Some("a path can't step through . or ..")
        );
        assert_eq!(
            path_problem("/a\nb").as_deref(),
            Some("a path can't hold a NUL or a line break")
        );
        assert_eq!(
            path_problem(&format!("/{}", "x".repeat(1100))).as_deref(),
            Some("a path is at most 1024 bytes")
        );
        assert_eq!(
            path_problem(""),
            Some("a path is a non-empty string".into())
        );
        assert_eq!(path_problem("/Users/me/file.txt"), None);
        assert_eq!(
            path_problem(&"y".repeat(200)),
            Some(format!("{} isn't an absolute path", "y".repeat(80)))
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_chosen_upload_is_a_real_readable_regular_file() {
        let dir = tempfile::tempdir().expect("dir");
        let root = resolved(&text(dir.path())).expect("root");
        let file = join(&root, "report.pdf");
        std::fs::write(&file, "pdf").expect("write");
        assert_eq!(chosen_path(&file), Ok(file.clone()));
        assert_eq!(chosen_path(&root), Err("folderUpload"));
        assert_eq!(chosen_path(&join(&root, "gone.txt")), Err("missing"));
        let link = join(&root, "link.pdf");
        std::os::unix::fs::symlink(&file, &link).expect("link");
        assert_eq!(chosen_path(&link), Err("symlink"));
        assert_eq!(chosen_path("relative"), Err("notAbsolute"));
        assert_eq!(chosen_path("/a/./b"), Err("traversal"));
    }

    #[test]
    #[cfg(unix)]
    fn a_download_target_is_a_new_file_in_a_real_folder_or_a_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let root = resolved(&text(dir.path())).expect("root");
        assert_eq!(download_target(&root), Ok((root.clone(), true)));
        let fresh = join(&root, "invoice.zip");
        assert_eq!(download_target(&fresh), Ok((fresh.clone(), false)));
        std::fs::write(&fresh, "x").expect("write");
        assert_eq!(download_target(&fresh), Err("exists"));
        assert_eq!(
            download_target(&join(&root, "nope/inner.zip")),
            Err("folderMissing")
        );
        assert_eq!(
            download_target(&join(&fresh, "inner.zip")),
            Err("notAFolder")
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn staging_copies_uploads_and_placing_moves_downloads_without_replacing() {
        let dir = tempfile::tempdir().expect("dir");
        let root = resolved(&text(dir.path())).expect("root");
        let source = join(&root, "a.txt");
        std::fs::write(&source, "hello").expect("write");
        assert!(private_folder(&join(&root, "stage")));
        let copy = stage_upload(&source, &join(&root, "stage/0")).expect("staged");
        assert_eq!(std::fs::read_to_string(&copy).expect("copy"), "hello");
        let target = join(&root, "b.txt");
        let placed = place_file(&source, &target);
        assert!(placed.ok, "{placed:?}");
        assert_eq!(placed.bytes, 5);
        assert!(missing(&source));
        std::fs::write(&source, "again").expect("write");
        let refused = place_file(&source, &target);
        assert_eq!(refused.reason.as_deref(), Some("exists"));
        assert_eq!(
            free_path_in(&root, "b.txt").expect("free"),
            join(&root, "b (1).txt")
        );
        let (staging, name) = plan_staging(&root, "f-1", "x/y.zip", None).expect("plan");
        assert!(staging.starts_with(&join(&root, ".ardia-arm-f-1-")));
        assert_eq!(name, "x_y.zip");
    }

    #[test]
    fn safe_names_drop_separators_leading_dots_and_line_breaks() {
        assert_eq!(safe_name("../a/b:c"), "_a_b_c");
        assert_eq!(safe_name("  .hidden\nname "), "hidden name");
        assert_eq!(safe_name(""), "download");
        assert_eq!(numbered("a.tar", 2), "a (2).tar");
        assert_eq!(numbered("noext", 1), "noext (1)");
        assert!(safe_name(&"é".repeat(300)).len() <= MAX_NAME_BYTES);
    }
}
