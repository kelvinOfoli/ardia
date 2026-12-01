use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cli::LaunchConfig;

pub const LOCK_FILE: &str = "ardia.lock";
pub const HAND_OFF_WAIT: Duration = Duration::from_secs(15);
pub const QUEUED_LINK_LIFETIME: Duration = Duration::from_secs(10 * 60);
pub const MAX_QUEUED_LINKS: usize = 64;
pub const MAX_QUEUE_FILES: usize = 64;
pub const MAX_QUEUE_FILE: u64 = 1024 * 1024;
pub const QUEUED_LINKS: &str = "launch_queued_links";
const QUEUE_VERSION: u64 = 1;

pub fn queue_in(cache_root: &Path, data_dir: &Path) -> PathBuf {
    cache_root.join(format!(
        "launch-links-{}",
        crate::adopt::data_dir_key(data_dir)
    ))
}

pub fn launch_queue(data_dir: &Path) -> Option<PathBuf> {
    crate::adopt::cache_root(&|name| std::env::var(name).ok()).map(|root| queue_in(&root, data_dir))
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default()
}

#[cfg(unix)]
struct QueueDir {
    fd: std::os::fd::OwnedFd,
}

#[cfg(unix)]
fn c_name(name: &str) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a name holds a NUL byte"))
}

#[cfg(unix)]
fn not_private(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{what}, so the launch link queue isn't used"),
    )
}

#[cfg(unix)]
fn fstatat_nofollow(dir: std::os::fd::RawFd, name: &std::ffi::CStr) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let found = unsafe {
        libc::fstatat(
            dir,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if found != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() })
}

#[cfg(unix)]
fn fstat_fd(fd: std::os::fd::RawFd) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() })
}

#[cfg(unix)]
fn open_dir_at(
    dir: std::os::fd::RawFd,
    name: &std::ffi::CStr,
    follow: bool,
) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    if !follow {
        flags |= libc::O_NOFOLLOW;
    }
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
pub const SYSTEM_ALIASES: &[&str] = &["var", "tmp", "etc"];

#[cfg(unix)]
fn is_system_alias(name: &str) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd};
    let Ok(entry) = c_name(name) else {
        return false;
    };
    let root = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root < 0 {
        return false;
    }
    let root = unsafe { std::os::fd::OwnedFd::from_raw_fd(root) };
    let trusted_parent =
        fstat_fd(root.as_raw_fd()).is_ok_and(|stat| stat.st_uid == 0 && stat.st_mode & 0o022 == 0);
    let Ok(stat) = fstatat_nofollow(root.as_raw_fd(), &entry) else {
        return false;
    };
    if !trusted_parent || !is_link(&stat) || stat.st_uid != 0 {
        return false;
    }
    let mut target = [0u8; 64];
    let read = unsafe {
        libc::readlinkat(
            root.as_raw_fd(),
            entry.as_ptr(),
            target.as_mut_ptr().cast(),
            target.len(),
        )
    };
    read > 0 && target[..read as usize] == *format!("private/{name}").as_bytes()
}

#[cfg(unix)]
fn without_system_alias(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut parts = path.components();
    let (Some(Component::RootDir), Some(Component::Normal(first))) = (parts.next(), parts.next())
    else {
        return path.to_path_buf();
    };
    let Some(first) = first
        .to_str()
        .filter(|name| SYSTEM_ALIASES.contains(name) && is_system_alias(name))
    else {
        return path.to_path_buf();
    };
    let mut resolved = PathBuf::from("/private").join(first);
    resolved.extend(parts.map(|part| part.as_os_str()));
    resolved
}

#[cfg(unix)]
fn is_link(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFLNK
}

#[cfg(unix)]
impl QueueDir {
    fn open(queue: &Path, create: bool) -> io::Result<QueueDir> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::path::Component;
        if !queue.is_absolute() {
            return Err(not_private("the queue folder isn't an absolute path"));
        }
        let resolved = without_system_alias(queue);
        let queue = resolved.as_path();
        let parts: Vec<&std::ffi::OsStr> = queue
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        if parts.len() != queue.components().count() - 1 || parts.is_empty() {
            return Err(not_private("the queue folder's path isn't plain"));
        }
        let root = unsafe {
            libc::open(
                c"/".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if root < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut at = unsafe { std::os::fd::OwnedFd::from_raw_fd(root) };
        let me = unsafe { libc::geteuid() };
        let (last, leading) = parts.split_last().expect("not empty");
        for part in leading {
            let name = c_name(&part.to_string_lossy())?;
            let stat = match fstatat_nofollow(at.as_raw_fd(), &name) {
                Ok(stat) => stat,
                Err(problem) if problem.kind() == io::ErrorKind::NotFound && create => {
                    let made = unsafe { libc::mkdirat(at.as_raw_fd(), name.as_ptr(), 0o700) };
                    if made != 0
                        && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
                    {
                        return Err(io::Error::last_os_error());
                    }
                    fstatat_nofollow(at.as_raw_fd(), &name)?
                }
                Err(problem) => return Err(problem),
            };
            if is_link(&stat) {
                return Err(not_private(&format!(
                    "{} is a link",
                    part.to_string_lossy()
                )));
            }
            at = open_dir_at(at.as_raw_fd(), &name, false).map_err(|problem| {
                if problem.raw_os_error() == Some(libc::ELOOP) {
                    not_private(&format!("{} is a link", part.to_string_lossy()))
                } else {
                    problem
                }
            })?;
        }
        let name = c_name(&last.to_string_lossy())?;
        if create {
            let made = unsafe { libc::mkdirat(at.as_raw_fd(), name.as_ptr(), 0o700) };
            if made != 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
                return Err(io::Error::last_os_error());
            }
        }
        let fd = open_dir_at(at.as_raw_fd(), &name, false).map_err(|problem| {
            if problem.raw_os_error() == Some(libc::ELOOP) {
                not_private("the queue folder is a link")
            } else {
                problem
            }
        })?;
        let stat = fstat_fd(fd.as_raw_fd())?;
        if stat.st_uid != me {
            return Err(not_private("the queue folder belongs to someone else"));
        }
        if stat.st_mode & 0o777 != 0o700 && unsafe { libc::fchmod(fd.as_raw_fd(), 0o700) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if fstat_fd(fd.as_raw_fd())?.st_mode & 0o777 != 0o700 {
            return Err(not_private("the queue folder isn't private"));
        }
        Ok(QueueDir { fd })
    }

    fn names(&self) -> Vec<String> {
        use std::os::fd::AsRawFd;
        let copy = unsafe { libc::dup(self.fd.as_raw_fd()) };
        if copy < 0 {
            return Vec::new();
        }
        let dir = unsafe { libc::fdopendir(copy) };
        if dir.is_null() {
            unsafe { libc::close(copy) };
            return Vec::new();
        }
        unsafe { libc::rewinddir(dir) };
        let mut names = Vec::new();
        while names.len() < MAX_QUEUE_FILES * 4 {
            let entry = unsafe { libc::readdir(dir) };
            if entry.is_null() {
                break;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
            if let Ok(name) = name.to_str()
                && is_record_name(name)
            {
                names.push(name.to_owned());
            }
        }
        unsafe { libc::closedir(dir) };
        names.sort();
        names
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let name = c_name(name).ok()?;
        let fd = unsafe {
            libc::openat(
                self.fd.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return None;
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_QUEUE_FILE {
            return None;
        }
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_QUEUE_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= MAX_QUEUE_FILE).then_some(bytes)
    }

    fn remove(&self, name: &str) -> bool {
        use std::os::fd::AsRawFd;
        c_name(name)
            .is_ok_and(|name| unsafe { libc::unlinkat(self.fd.as_raw_fd(), name.as_ptr(), 0) } == 0)
    }

    fn write(&self, name: &str, body: &[u8]) -> io::Result<()> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let staging = c_name(&format!(".{name}.tmp"))?;
        let target = c_name(name)?;
        let fd = unsafe {
            libc::openat(
                self.fd.as_raw_fd(),
                staging.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        let written = file.write_all(body).and_then(|()| {
            let moved = unsafe {
                libc::renameat(
                    self.fd.as_raw_fd(),
                    staging.as_ptr(),
                    self.fd.as_raw_fd(),
                    target.as_ptr(),
                )
            };
            if moved == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
        if written.is_err() {
            unsafe { libc::unlinkat(self.fd.as_raw_fd(), staging.as_ptr(), 0) };
        }
        written
    }
}

#[cfg(unix)]
fn is_record_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let Some((stamp, id)) = stem.split_once('-') else {
        return false;
    };
    stamp.len() == 20
        && stamp.bytes().all(|b| b.is_ascii_digit())
        && id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[cfg(unix)]
struct Record {
    queued_at: u128,
    urls: Vec<String>,
}

#[cfg(unix)]
fn parse_record(bytes: &[u8]) -> Option<Record> {
    let saved: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let fields = saved.as_object()?;
    if fields.len() != 3 || saved["version"].as_u64() != Some(QUEUE_VERSION) {
        return None;
    }
    let queued_at = u128::from(saved["queuedAt"].as_u64()?);
    let urls = saved["urls"]
        .as_array()?
        .iter()
        .map(|url| url.as_str().map(str::to_owned))
        .collect::<Option<Vec<String>>>()?;
    Some(Record { queued_at, urls })
}

#[cfg(unix)]
fn openable_links(record: Record) -> Vec<String> {
    let now = now_ms();
    let fresh =
        record.queued_at <= now && now - record.queued_at < QUEUED_LINK_LIFETIME.as_millis();
    if !fresh {
        return Vec::new();
    }
    record
        .urls
        .into_iter()
        .filter(|url| crate::links::is_openable(url))
        .take(MAX_QUEUED_LINKS)
        .collect()
}

#[cfg(unix)]
pub fn enqueue(queue: &Path, urls: &[String]) -> io::Result<PathBuf> {
    let dir = QueueDir::open(queue, true)?;
    let name = format!("{:020}-{}.json", now_ms(), uuid::Uuid::new_v4().simple());
    let kept: Vec<&String> = urls
        .iter()
        .filter(|url| crate::links::is_openable(url))
        .take(MAX_QUEUED_LINKS)
        .collect();
    let body = serde_json::to_vec(&serde_json::json!({
        "version": QUEUE_VERSION,
        "queuedAt": now_ms() as u64,
        "urls": kept,
    }))?;
    if body.len() as u64 > MAX_QUEUE_FILE {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "these links are too long to keep for the running Ardia",
        ));
    }
    dir.write(&name, &body)?;
    Ok(queue.join(name))
}

#[cfg(unix)]
fn claim_in(dir: &QueueDir, name: &str) -> Option<Vec<String>> {
    let record = parse_record(&dir.read(name)?)?;
    dir.remove(name).then(|| openable_links(record))
}

#[cfg(unix)]
pub fn claim_queued(file: &Path) -> Option<Vec<String>> {
    let name = file.file_name()?.to_str()?;
    if !is_record_name(name) {
        return None;
    }
    let dir = QueueDir::open(file.parent()?, false).ok()?;
    claim_in(&dir, name)
}

#[cfg(unix)]
pub fn take_queued(queue: &Path) -> Vec<String> {
    let Ok(dir) = QueueDir::open(queue, false) else {
        return Vec::new();
    };
    dir.names()
        .iter()
        .take(MAX_QUEUE_FILES)
        .filter_map(|name| claim_in(&dir, name))
        .flatten()
        .collect()
}

#[cfg(unix)]
pub fn discard_queued(queue: &Path) {
    let Ok(dir) = QueueDir::open(queue, false) else {
        return;
    };
    for name in dir.names() {
        if dir.read(&name).as_deref().and_then(parse_record).is_some() {
            dir.remove(&name);
        }
    }
}

#[cfg(not(unix))]
pub fn enqueue(_: &Path, _: &[String]) -> io::Result<PathBuf> {
    Err(io::Error::other("launch links aren't queued here"))
}

#[cfg(not(unix))]
pub fn claim_queued(_: &Path) -> Option<Vec<String>> {
    None
}

#[cfg(not(unix))]
pub fn take_queued(_: &Path) -> Vec<String> {
    Vec::new()
}

#[cfg(not(unix))]
pub fn discard_queued(_: &Path) {}

pub fn deliver_queued(data_dir: &Path, coordinator: &crate::coordinator::AppCoordinator) {
    let Some(queue) = launch_queue(data_dir) else {
        return;
    };
    let urls = take_queued(&queue);
    if urls.is_empty() {
        return;
    }
    log::info!(
        "opening {} links another launch left while this one was starting",
        urls.len()
    );
    ardia_telemetry::counts::add(QUEUED_LINKS, urls.len() as u64);
    coordinator.queue_urls(urls);
}

#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
}

impl InstanceLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug)]
pub enum Claim {
    Ours(InstanceLock),
    Taken { pid: Option<u32> },
}

pub fn claim(data_dir: &Path) -> io::Result<Claim> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(LOCK_FILE);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg_attr(not(unix), allow(clippy::map_identity))]
    let mut file = options.open(&path).map_err(|problem| {
        #[cfg(unix)]
        if problem.raw_os_error() == Some(libc::ELOOP) {
            return io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a link, so it can't be the lock", path.display()),
            );
        }
        problem
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} isn't a regular file, so it can't be the lock",
                path.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} has other names, so it can't be the lock",
                    path.display()
                ),
            ));
        }
    }
    match file.try_lock() {
        Ok(()) => {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            writeln!(file, "{}", std::process::id())?;
            file.flush()?;
            #[cfg(windows)]
            write_pid_beside(&path);
            Ok(Claim::Ours(InstanceLock { _file: file, path }))
        }
        Err(TryLockError::WouldBlock) => {
            let mut text = String::new();
            #[cfg(windows)]
            let _ = std::fs::File::open(pid_beside(&path))
                .and_then(|mut beside| beside.read_to_string(&mut text));
            #[cfg(not(windows))]
            let _ = file.read_to_string(&mut text);
            Ok(Claim::Taken {
                pid: text.trim().parse().ok(),
            })
        }
        Err(TryLockError::Error(problem)) => Err(problem),
    }
}

#[cfg(windows)]
fn pid_beside(lock: &Path) -> PathBuf {
    lock.with_extension("pid")
}

#[cfg(windows)]
fn write_pid_beside(lock: &Path) {
    let beside = pid_beside(lock);
    let staged = lock.with_extension(format!("pid.{}", std::process::id()));
    let written = std::fs::write(&staged, std::process::id().to_string())
        .and_then(|_| std::fs::rename(&staged, &beside));
    if let Err(problem) = written {
        let _ = std::fs::remove_file(&staged);
        log::warn!("a second launch won't see this Ardia's pid: {problem}");
    }
}

pub fn hand_off(config: &LaunchConfig, pid: Option<u32>) -> i32 {
    hand_off_with(
        config,
        pid,
        HAND_OFF_WAIT,
        launch_queue(&config.data_dir).as_deref(),
    )
}

pub fn hand_off_with(
    config: &LaunchConfig,
    pid: Option<u32>,
    wait: Duration,
    queue: Option<&Path>,
) -> i32 {
    let who = pid.map_or_else(
        || "Another Ardia".to_owned(),
        |pid| format!("Another Ardia (pid {pid})"),
    );
    let folder = config.data_dir.display();
    #[cfg(any(unix, windows))]
    if config.ipc {
        match forward(&config.socket_path(), &config.open_urls, wait) {
            Ok(opened) if opened == config.open_urls.len() => {
                match opened {
                    0 => println!("{who} is already running with {folder}."),
                    1 => println!("{who} is running with {folder}, so it opened the link."),
                    _ => {
                        println!("{who} is running with {folder}, so it opened the {opened} links.")
                    }
                }
                return 0;
            }
            Ok(opened) => {
                eprintln!(
                    "{who} is running with {folder}, but it opened only {opened} of {} links.",
                    config.open_urls.len()
                );
                return 1;
            }
            Err(problem) => {
                log::warn!("the running Ardia didn't answer: {problem}");
                #[cfg(unix)]
                if let Some(code) = leave_for_later(config, queue, &who) {
                    return code;
                }
            }
        }
    }
    eprintln!("{who} is already using {folder}. Quit it first, or pass --data-dir to run another.");
    1
}

#[cfg(unix)]
fn leave_for_later(config: &LaunchConfig, queue: Option<&Path>, who: &str) -> Option<i32> {
    let queue = queue.filter(|_| !config.open_urls.is_empty())?;
    let file = match enqueue(queue, &config.open_urls) {
        Ok(file) => file,
        Err(problem) => {
            log::warn!("couldn't keep the links for the running Ardia: {problem}");
            return None;
        }
    };
    if std::os::unix::net::UnixStream::connect(config.socket_path()).is_ok()
        && let Some(urls) = claim_queued(&file)
    {
        return match forward(&config.socket_path(), &urls, Duration::from_secs(2)) {
            Ok(opened) if opened == urls.len() => Some(0),
            _ => None,
        };
    }
    let folder = config.data_dir.display();
    match config.open_urls.len() {
        1 => println!(
            "{who} is still starting with {folder}; it will open the link when it's ready."
        ),
        n => println!(
            "{who} is still starting with {folder}; it will open the {n} links when it's ready."
        ),
    }
    Some(0)
}

#[cfg(unix)]
fn connect_patiently(socket: &Path, wait: Duration) -> io::Result<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    let deadline = Instant::now() + wait;
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(problem)
                if Instant::now() < deadline
                    && matches!(
                        problem.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(problem) => return Err(problem),
        }
    }
}

pub fn forward_lines(
    reader: &mut impl io::BufRead,
    writer: &mut impl Write,
    urls: &[String],
) -> usize {
    use std::io::BufRead;

    use serde_json::{Value, json};

    let mut ask = |id: usize, method: &str, params: Value| -> io::Result<()> {
        writeln!(
            writer,
            "{}",
            json!({ "id": id, "method": method, "params": params })
        )?;
        writer.flush()?;
        let mut line = String::new();
        let limit = crate::ipc::wire::MAX_LINE as u64;
        if (&mut *reader).take(limit).read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the running Ardia hung up",
            ));
        }
        let reply: Value = serde_json::from_str(&line)
            .map_err(|problem| io::Error::new(io::ErrorKind::InvalidData, problem))?;
        let answer_id = reply.get("id");
        let matches_request = answer_id.and_then(Value::as_u64) == Some(id as u64);
        let result = reply.get("result");
        let error = reply.get("error");
        if matches_request && result.is_some() && error.is_none() {
            return Ok(());
        }
        let refusal = answer_id.is_some_and(Value::is_null) && result.is_none();
        let Some(error) = error.filter(|_| result.is_none() && (matches_request || refusal)) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the running Ardia sent an invalid reply",
            ));
        };
        if matches_request
            && error.get("message").and_then(Value::as_str)
                == Some(crate::control_protocol::NO_ANSWER_IN_TIME)
        {
            log::info!("the running Ardia is still starting, so the link opens once it's ready");
            return Ok(());
        }
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the running Ardia refused");
        Err(io::Error::other(message.to_owned()))
    };
    let mut opened = 0;
    for (index, url) in urls.iter().enumerate() {
        match ask(index, "open_url", json!({ "url": url })) {
            Ok(()) => opened += 1,
            Err(problem) => log::warn!("a link didn't open in the running Ardia: {problem}"),
        }
    }
    opened
}

#[cfg(unix)]
pub fn forward(socket: &Path, urls: &[String], wait: Duration) -> io::Result<usize> {
    let stream = connect_patiently(socket, wait)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = io::BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    Ok(forward_lines(&mut reader, &mut writer, urls))
}

#[cfg(windows)]
fn connect_pipe_patiently(name: &str, wait: Duration) -> io::Result<File> {
    use std::time::Instant;

    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = Instant::now() + wait;
    loop {
        match OpenOptions::new().read(true).write(true).open(name) {
            Ok(pipe) => return Ok(pipe),
            Err(problem)
                if Instant::now() < deadline
                    && (problem.kind() == io::ErrorKind::NotFound
                        || problem.raw_os_error() == Some(ERROR_PIPE_BUSY)) =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(problem) => return Err(problem),
        }
    }
}

#[cfg(windows)]
pub fn forward(socket: &Path, urls: &[String], wait: Duration) -> io::Result<usize> {
    use crate::ipc::socket::identity;

    let name = crate::ipc::socket::own_pipe_name(socket)
        .ok_or_else(|| io::Error::other("this Windows user's identity can't be read"))?;
    let user = identity::current_user()
        .ok_or_else(|| io::Error::other("this Windows user's identity can't be read"))?;
    let pipe = connect_pipe_patiently(&name, wait)?;
    if !identity::server_is(&pipe, &user) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the control pipe belongs to another user",
        ));
    }
    let urls = urls.to_vec();
    let budget = Duration::from_secs(10).saturating_mul(urls.len().max(1) as u32);
    let (sender, answered) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("ardia-hand-off".into())
        .spawn(move || {
            let mut reader = io::BufReader::new(match pipe.try_clone() {
                Ok(copy) => copy,
                Err(problem) => {
                    let _ = sender.send(Err(problem));
                    return;
                }
            });
            let mut writer = pipe;
            let _ = sender.send(Ok(forward_lines(&mut reader, &mut writer, &urls)));
        })?;
    match answered.recv_timeout(budget) {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the running Ardia didn't answer in time",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hand_off_asks_for_each_link_and_counts_what_opened() {
        let replies = [
            serde_json::json!({ "id": 0, "result": {} }).to_string(),
            serde_json::json!({ "id": 1, "error": { "code": "refused", "message": "nope" } })
                .to_string(),
            serde_json::json!({
                "id": 2,
                "error": { "code": "busy", "message": crate::control_protocol::NO_ANSWER_IN_TIME }
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";
        let mut reader = io::Cursor::new(replies.into_bytes());
        let mut written = Vec::new();
        let urls = [
            "https://a.example/".to_owned(),
            "https://b.example/".to_owned(),
            "https://c.example/".to_owned(),
        ];
        assert_eq!(forward_lines(&mut reader, &mut written, &urls), 2);
        let asked: Vec<serde_json::Value> = String::from_utf8(written)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(asked.len(), 3);
        assert!(asked.iter().all(|a| a["method"] == "open_url"));
        assert_eq!(asked[2]["params"]["url"], "https://c.example/");
        let mut hung_up = io::Cursor::new(Vec::new());
        assert_eq!(forward_lines(&mut hung_up, &mut Vec::new(), &urls[..1]), 0);
    }

    #[test]
    fn hand_off_requires_an_answer_for_the_link_it_sent() {
        let urls = ["https://a.example/".to_owned()];
        for reply in [
            "{}",
            r#"{"id":0}"#,
            r#"{"id":1,"result":{}}"#,
            r#"{"id":null,"result":{}}"#,
            r#"{"id":0,"result":{},"error":{}}"#,
        ] {
            assert_eq!(
                forward_lines(&mut io::Cursor::new(reply), &mut Vec::new(), &urls),
                0,
                "{reply}"
            );
        }
    }

    #[test]
    fn one_instance_holds_a_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let first = match claim(dir.path()).unwrap() {
            Claim::Ours(lock) => lock,
            Claim::Taken { .. } => panic!("an empty folder is free"),
        };
        assert_eq!(first.path(), dir.path().join(LOCK_FILE));
        match claim(dir.path()).unwrap() {
            Claim::Taken { pid } => assert_eq!(pid, Some(std::process::id())),
            Claim::Ours(_) => panic!("a second instance can't share the folder"),
        }
        drop(first);
        assert!(
            matches!(claim(dir.path()).unwrap(), Claim::Ours(_)),
            "the folder frees up on exit"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_lock_file_is_refused_and_its_target_kept() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("sentinel");
        std::fs::write(&sentinel, b"keep me").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(&sentinel, data.join(LOCK_FILE)).unwrap();
        let refused = claim(&data).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{refused}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep me");
        std::fs::remove_file(data.join(LOCK_FILE)).unwrap();
        std::fs::hard_link(&sentinel, data.join(LOCK_FILE)).unwrap();
        let refused = claim(&data).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{refused}");
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"keep me",
            "a second name for a file is refused too"
        );
        std::fs::remove_file(data.join(LOCK_FILE)).unwrap();
        std::fs::create_dir(data.join(LOCK_FILE)).unwrap();
        assert!(claim(&data).is_err(), "a folder can't be the lock either");
    }

    #[cfg(unix)]
    #[test]
    fn links_from_a_launch_while_the_first_is_still_deciding_wait_for_it() {
        let data = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let queue = queue_in(cache.path(), data.path());
        let parsed = crate::cli::parse(
            [
                "ardia".into(),
                "--data-dir".into(),
                data.path().as_os_str().to_owned(),
                "https://example.com/a".into(),
                "https://example.com/b".into(),
            ],
            &|_| None,
        );
        let crate::cli::CliOutcome::Run(config) = parsed else {
            panic!("no launch config");
        };
        assert!(config.ipc);
        let code = hand_off_with(&config, Some(1), Duration::from_millis(200), Some(&queue));
        assert_eq!(
            code, 0,
            "the links wait for the running Ardia instead of being lost"
        );
        assert_eq!(
            take_queued(&queue),
            ["https://example.com/a", "https://example.com/b"]
        );
        assert!(
            take_queued(&queue).is_empty(),
            "each link is delivered once"
        );
        assert!(
            !queue.starts_with(data.path()),
            "the queue lives outside the profile"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_link_is_claimed_once_and_stale_or_foreign_files_are_dropped() {
        let cache = tempfile::tempdir().unwrap();
        let queue = cache.path().join("launch-links-x");
        let file = enqueue(&queue, &["https://example.com".to_owned()]).unwrap();
        assert_eq!(
            claim_queued(&file),
            Some(vec!["https://example.com".to_owned()])
        );
        assert_eq!(claim_queued(&file), None, "already claimed");
        std::fs::write(
            queue.join("00000000000000000001-0123456789abcdef0123456789abcdef.json"),
            serde_json::json!({"version": 1, "queuedAt": 1, "urls": ["https://old.example"]})
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            queue.join("00000000000000000002-0123456789abcdef0123456789abcdee.json"),
            serde_json::json!({"version": 2, "queuedAt": now_ms() as u64, "urls": ["https://x.example"]})
                .to_string(),
        )
        .unwrap();
        assert!(take_queued(&queue).is_empty());
        let left: Vec<String> = std::fs::read_dir(&queue)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            left,
            ["00000000000000000002-0123456789abcdef0123456789abcdee.json"],
            "a stale record is dropped, a file of another version isn't a record and stays"
        );
        enqueue(&queue, &["https://example.com".to_owned()]).unwrap();
        discard_queued(&queue);
        assert!(take_queued(&queue).is_empty(), "a refused start drops them");
    }

    #[cfg(unix)]
    #[test]
    fn only_queue_records_are_ever_removed_from_the_queue_folder() {
        let cache = tempfile::tempdir().unwrap();
        let queue = cache.path().join("launch-links-x");
        enqueue(&queue, &["https://example.com/a".to_owned()]).unwrap();
        let notes = queue.join("notes.json");
        std::fs::write(&notes, b"{\"mine\":true}").unwrap();
        let lookalike = queue.join("00000000000000000001-0123456789abcdef0123456789abcdef.json");
        std::fs::write(&lookalike, b"{\"version\":1,\"not\":\"a record\"}").unwrap();
        assert_eq!(take_queued(&queue), ["https://example.com/a"]);
        discard_queued(&queue);
        assert_eq!(std::fs::read(&notes).unwrap(), b"{\"mine\":true}");
        assert!(
            lookalike.exists(),
            "a file that doesn't parse as a queue record stays"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_queue_folder_behind_a_link_is_never_read_or_cleared() {
        let cache = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let real = elsewhere.path().join("real");
        enqueue(&real, &["https://example.com/a".to_owned()]).unwrap();
        let before: Vec<_> = std::fs::read_dir(&real)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        let queue = cache.path().join("launch-links-x");
        std::os::unix::fs::symlink(&real, &queue).unwrap();
        assert!(
            take_queued(&queue).is_empty(),
            "nothing is taken through a link"
        );
        discard_queued(&queue);
        for file in &before {
            assert!(
                file.exists(),
                "{} was removed through a link",
                file.display()
            );
        }
        assert!(enqueue(&queue, &["https://example.com/b".to_owned()]).is_err());
        let parent_link = cache.path().join("cache-link");
        std::os::unix::fs::symlink(elsewhere.path(), &parent_link).unwrap();
        assert!(
            take_queued(&parent_link.join("real")).is_empty(),
            "a link earlier in the path"
        );
        for file in &before {
            assert!(file.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn queued_links_get_the_same_checks_as_links_sent_over_the_socket() {
        let cache = tempfile::tempdir().unwrap();
        let queue = cache.path().join("launch-links-x");
        let long = format!("https://example.com/{}", "a".repeat(40 * 1024));
        enqueue(
            &queue,
            &[
                "https://example.com/ok".to_owned(),
                "https://example.com/\u{7}bell".to_owned(),
                long,
            ],
        )
        .unwrap();
        assert_eq!(take_queued(&queue), ["https://example.com/ok"]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&queue).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_system_link_that_isnt_a_root_alias_is_never_followed() {
        let link = Path::new("/usr/share/zoneinfo");
        if !std::fs::symlink_metadata(link).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return;
        }
        let opened = QueueDir::open(&link.join("America"), false);
        let Err(problem) = opened else {
            panic!("a queue folder was opened through a link");
        };
        assert!(
            problem.to_string().contains("zoneinfo") && problem.to_string().contains("link"),
            "refused at the link itself: {problem}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_root_system_aliases_are_resolved_and_nothing_after_them() {
        assert_eq!(
            without_system_alias(Path::new("/var/folders/x/T")),
            Path::new("/private/var/folders/x/T")
        );
        assert_eq!(
            without_system_alias(Path::new("/tmp/a")),
            Path::new("/private/tmp/a")
        );
        assert_eq!(
            without_system_alias(Path::new("/usr/share/zoneinfo")),
            Path::new("/usr/share/zoneinfo"),
            "only a root alias, never a link deeper down"
        );
        assert_eq!(
            without_system_alias(Path::new("/Users/me/var/x")),
            Path::new("/Users/me/var/x")
        );
    }
}
