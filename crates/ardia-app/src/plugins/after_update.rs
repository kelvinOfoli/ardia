use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use serde_json::{Value, json};

use super::programs::{self, LEASES, Places};

pub const MARKER: &str = ".after-update";
pub const CLAIM: &str = ".after-update-claim";
pub const STEP_DEADLINE: Duration = Duration::from_secs(300);
pub const STEP_GRACE: Duration = Duration::from_secs(3);
pub const QUIT_GRACE: Duration = Duration::from_secs(1);
pub const QUIT_REAP: Duration = Duration::from_millis(500);
pub const QUIT_BUDGET: Duration = Duration::from_millis(2500);
pub const QUIT_STOPS_FILE: &str = "after-update-quit-stops.json";
pub const PROGRAMS_HOME: &str = "ProgramsHome";
const POLL: Duration = Duration::from_millis(10);
const MEMBERS_CAP: usize = 4096;
const STUCK: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuitStops {
    pub exited_on_term: u64,
    pub killed: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Code(i32),
    Failed,
    Interrupted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotStarted {
    Failed,
    Quitting,
}

#[derive(Default)]
struct Book {
    groups: HashSet<i32>,
    stopped: HashSet<i32>,
    settling: HashSet<i32>,
    launching: usize,
    quitting: bool,
}

#[derive(Default)]
pub struct Runs {
    book: Mutex<Book>,
}

static RUNS: LazyLock<Runs> = LazyLock::new(Runs::default);

pub fn runs() -> &'static Runs {
    &RUNS
}

fn send(group: i32, signal: i32) {
    unsafe {
        libc::kill(-group, signal);
    }
}

#[cfg(target_os = "macos")]
fn leader_exited(pid: i32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    loop {
        let got = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if got == 0 {
            return info.si_pid == pid;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return true;
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn leader_exited(pid: i32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let got = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    got != 0 || unsafe { info.si_pid() } == pid
}

#[cfg(target_os = "macos")]
fn group_members(group: i32) -> Vec<i32> {
    let mut pids = vec![0 as libc::pid_t; MEMBERS_CAP];
    let size = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    let listed = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), size) };
    if listed < 0 {
        return Vec::new();
    }
    pids.into_iter().filter(|pid| *pid > 0).collect()
}

#[cfg(not(target_os = "macos"))]
fn group_members(group: i32) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
                    let state = *fields.first()?;
                    let pgrp: i32 = fields.get(2)?.parse().ok()?;
                    Some(pgrp == group && state != "Z")
                })
                .unwrap_or(false)
        })
        .collect()
}

fn members_left(group: i32) -> usize {
    let leader_done = leader_exited(group);
    group_members(group)
        .into_iter()
        .filter(|pid| !(leader_done && *pid == group))
        .count()
}

fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

impl Runs {
    pub fn is_quitting(&self) -> bool {
        self.book.lock().quitting
    }

    pub fn running(&self) -> usize {
        let book = self.book.lock();
        book.groups.len() + book.launching
    }

    pub fn spawn(
        &self,
        program: &Path,
        arguments: &[String],
        environment: &[(String, String)],
        directory: &Path,
    ) -> Result<Child, NotStarted> {
        {
            let mut book = self.book.lock();
            if book.quitting {
                return Err(NotStarted::Quitting);
            }
            book.launching += 1;
        }
        let spawned = Command::new(program)
            .args(arguments)
            .env_clear()
            .envs(environment.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut book = self.book.lock();
        let Ok(mut child) = spawned else {
            book.launching -= 1;
            return Err(NotStarted::Failed);
        };
        if book.quitting {
            drop(book);
            send(child.id() as i32, libc::SIGKILL);
            let _ = child.wait();
            self.book.lock().launching -= 1;
            return Err(NotStarted::Quitting);
        }
        book.launching -= 1;
        book.groups.insert(child.id() as i32);
        Ok(child)
    }

    fn signal_unless_stopped(&self, group: i32, signal: i32) -> bool {
        let book = self.book.lock();
        if book.stopped.contains(&group) || !book.groups.contains(&group) {
            return false;
        }
        send(group, signal);
        true
    }

    fn end_group(&self, group: i32, grace: Duration) {
        if !self.signal_unless_stopped(group, libc::SIGTERM) {
            return;
        }
        if !until(grace, || members_left(group) == 0) {
            self.signal_unless_stopped(group, libc::SIGKILL);
            until(grace, || members_left(group) == 0);
        }
    }

    fn reap(&self, mut child: Child) -> Option<(std::process::ExitStatus, bool)> {
        let group = child.id() as i32;
        if !until(STUCK, || leader_exited(group)) {
            return None;
        }
        let end = Instant::now() + QUIT_BUDGET + QUIT_REAP;
        let stopped = loop {
            let mut book = self.book.lock();
            if !book.settling.contains(&group) || Instant::now() >= end {
                book.groups.remove(&group);
                book.settling.remove(&group);
                break book.stopped.remove(&group);
            }
            drop(book);
            std::thread::sleep(POLL);
        };
        child.wait().ok().map(|status| (status, stopped))
    }

    pub fn wait(&self, child: Child, deadline: Duration, grace: Duration) -> Ended {
        let group = child.id() as i32;
        let stopped = || self.book.lock().stopped.contains(&group);
        let exited = until(deadline, || leader_exited(group) || stopped()) && leader_exited(group);
        if stopped() {
            if !until(QUIT_GRACE + QUIT_REAP, || leader_exited(group)) {
                let book = self.book.lock();
                if book.groups.contains(&group) {
                    send(group, libc::SIGKILL);
                }
            }
            self.reap(child);
            return Ended::Interrupted;
        }
        self.end_group(group, grace);
        match self.reap(child) {
            Some((_, true)) => Ended::Interrupted,
            Some((status, false)) if exited => status.code().map_or(Ended::Failed, Ended::Code),
            _ => Ended::Failed,
        }
    }

    pub fn begin_quit(&self) {
        self.book.lock().quitting = true;
    }

    pub fn stop_for_quit(&self, grace: Duration, budget: Duration) -> QuitStops {
        let began = Instant::now();
        self.book.lock().quitting = true;
        until(QUIT_REAP.min(budget / 4), || {
            self.book.lock().launching == 0
        });
        let term_start = Instant::now();
        let targets: Vec<i32> = {
            let mut book = self.book.lock();
            let fresh: Vec<i32> = book
                .groups
                .iter()
                .filter(|g| !book.stopped.contains(*g))
                .copied()
                .collect();
            for group in &fresh {
                book.stopped.insert(*group);
                book.settling.insert(*group);
                send(*group, libc::SIGTERM);
            }
            fresh
        };
        let mut stops = QuitStops::default();
        if targets.is_empty() {
            until(budget.saturating_sub(began.elapsed()), || {
                self.book.lock().launching == 0
            });
            return stops;
        }
        let mut pending: Vec<i32> = targets.clone();
        let term_end = term_start + grace.min(budget.saturating_sub(began.elapsed()));
        loop {
            pending.retain(|group| {
                let gone = members_left(*group) == 0;
                if gone {
                    stops.exited_on_term += 1;
                }
                !gone
            });
            if pending.is_empty() || Instant::now() >= term_end {
                break;
            }
            std::thread::sleep(POLL);
        }
        stops.killed = pending.len() as u64;
        {
            let book = self.book.lock();
            for group in pending.iter().filter(|g| book.groups.contains(*g)) {
                send(*group, libc::SIGKILL);
            }
        }
        let kill_end = began + budget.saturating_sub(QUIT_REAP);
        until(kill_end.saturating_duration_since(Instant::now()), || {
            pending.iter().all(|group| members_left(*group) == 0)
        });
        {
            let mut book = self.book.lock();
            for group in &targets {
                book.settling.remove(group);
            }
        }
        let left = budget.saturating_sub(began.elapsed());
        until(left, || {
            let book = self.book.lock();
            book.launching == 0 && targets.iter().all(|g| !book.groups.contains(g))
        });
        stops
    }
}

fn version_folder(places: &Places, plugin: &str, version: &str) -> PathBuf {
    places.plugin_store(plugin).join(version)
}

fn is_real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

pub fn needs_run(places: &Places, plugin: &str, version: &str) -> bool {
    let folder = version_folder(places, plugin, version);
    is_real_folder(&folder) && std::fs::symlink_metadata(folder.join(MARKER)).is_err()
}

fn create_new(path: &Path, text: &[u8]) -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .and_then(|mut file| file.write_all(text))
        .is_ok()
}

#[cfg(target_os = "macos")]
fn started_at(pid: i32) -> Option<u64> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (read == size).then_some(info.pbi_start_tvsec)
}

#[cfg(not(target_os = "macos"))]
fn started_at(pid: i32) -> Option<u64> {
    (unsafe { libc::kill(pid, 0) } == 0).then_some(0)
}

fn claim_is_live(claim: &Path) -> bool {
    let crate::opened_file::Opened::File(file, meta) =
        crate::opened_file::open(claim, crate::opened_file::Links::Refuse)
    else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Some(pid) = crate::opened_file::read_limited(file, 64)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 0)
    else {
        return false;
    };
    let written = meta
        .modified()
        .ok()
        .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    started_at(pid).is_some_and(|started| started <= written)
}

fn unique_beside(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    path.with_file_name(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ))
}

fn create_whole(path: &Path, text: &[u8]) -> bool {
    let temp = unique_beside(path);
    if !create_new(&temp, text) {
        return false;
    }
    let linked = std::fs::hard_link(&temp, path).is_ok();
    let _ = std::fs::remove_file(&temp);
    linked
}

pub fn claim(places: &Places, plugin: &str, version: &str) -> bool {
    let claim = version_folder(places, plugin, version).join(CLAIM);
    let text = format!("{}\n", std::process::id());
    programs::with_plugin_lock(places, plugin, || {
        if create_whole(&claim, text.as_bytes()) {
            return true;
        }
        if std::fs::symlink_metadata(&claim).is_err() || claim_is_live(&claim) {
            return false;
        }
        let _ = std::fs::remove_file(&claim);
        create_whole(&claim, text.as_bytes())
    })
    .unwrap_or(false)
}

pub fn release(places: &Places, plugin: &str, version: &str) {
    let _ = std::fs::remove_file(version_folder(places, plugin, version).join(CLAIM));
}

pub fn lease(places: &Places, plugin: &str, version: &str) -> Option<PathBuf> {
    let path = version_folder(places, plugin, version)
        .join(LEASES)
        .join(std::process::id().to_string());
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .ok()
        .map(|_| path)
}

pub fn mark(places: &Places, plugin: &str, version: &str) {
    create_new(&version_folder(places, plugin, version).join(MARKER), b"");
}

pub fn child_environment(
    places: &Places,
    data_dir: &Path,
    cli_home: Option<&str>,
) -> Vec<(String, String)> {
    let mut environment: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| !k.starts_with("ARDIA_"))
        .collect();
    if places.confined.is_none() {
        return environment;
    }
    let home = places
        .store
        .parent()
        .unwrap_or(data_dir)
        .join(PROGRAMS_HOME);
    let _ = std::fs::create_dir_all(&home);
    let mut set = |key: &str, value: String| {
        environment.retain(|(k, _)| k != key);
        environment.push((key.to_owned(), value));
    };
    set("HOME", home.display().to_string());
    set("ARDIA_DATA_DIR", data_dir.display().to_string());
    if let Some(cli_home) = cli_home {
        set("ARDIA_CLI_HOME", cli_home.to_owned());
    }
    environment
}

pub struct Run {
    pub plugin: String,
    pub version: String,
    pub steps: Vec<(String, Vec<String>)>,
    pub places: Places,
    pub trusted: Box<dyn Fn(&Path) -> bool + Send>,
    pub environment: Vec<(String, String)>,
    pub still_asked: Box<dyn Fn() -> bool + Send>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Marked,
    Failed,
    Held,
}

pub fn run_steps(runs: &Runs, run: &Run) -> Outcome {
    if runs.is_quitting() || !claim(&run.places, &run.plugin, &run.version) {
        return Outcome::Held;
    }
    if !needs_run(&run.places, &run.plugin, &run.version) {
        release(&run.places, &run.plugin, &run.version);
        return Outcome::Held;
    }
    let leased = lease(&run.places, &run.plugin, &run.version);
    let outcome = run_claimed(runs, run);
    if let Some(leased) = leased {
        let _ = std::fs::remove_file(leased);
    }
    release(&run.places, &run.plugin, &run.version);
    outcome
}

fn run_claimed(runs: &Runs, run: &Run) -> Outcome {
    let directory = std::env::temp_dir();
    let mut succeeded = true;
    for (program, arguments) in &run.steps {
        if !(run.still_asked)() {
            return Outcome::Held;
        }
        let started = programs::while_current(&run.plugin, &run.version, &run.places, |folder| {
            if !(run.trusted)(folder) || !programs::runnable(folder, program) {
                return None;
            }
            Some(runs.spawn(
                &folder.join(program),
                arguments,
                &run.environment,
                &directory,
            ))
        });
        match started {
            None => return Outcome::Held,
            Some(None) => return Outcome::Failed,
            Some(Some(Err(NotStarted::Quitting))) => return Outcome::Held,
            Some(Some(Err(NotStarted::Failed))) => succeeded = false,
            Some(Some(Ok(child))) => match runs.wait(child, STEP_DEADLINE, STEP_GRACE) {
                Ended::Interrupted => return Outcome::Held,
                Ended::Code(0) => {}
                Ended::Code(_) | Ended::Failed => succeeded = false,
            },
        }
    }
    if succeeded && (run.still_asked)() {
        mark(&run.places, &run.plugin, &run.version);
        Outcome::Marked
    } else {
        Outcome::Failed
    }
}

pub fn record_quit_stops(data_dir: &Path, stops: QuitStops, consent: &str) {
    if consent.is_empty() || (stops.exited_on_term == 0 && stops.killed == 0) {
        return;
    }
    let path = data_dir.join(QUIT_STOPS_FILE);
    let (saved_consent, saved) = read_quit_stops(&path);
    let base = if saved_consent == consent {
        saved
    } else {
        QuitStops::default()
    };
    let doc = json!({
        "consent": consent,
        "exitedOnTerm": base.exited_on_term + stops.exited_on_term,
        "killed": base.killed + stops.killed,
    });
    let temp = unique_beside(&path);
    if create_new(&temp, doc.to_string().as_bytes()) && std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

fn read_quit_stops(path: &Path) -> (String, QuitStops) {
    let Some(doc) = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return (String::new(), QuitStops::default());
    };
    let count = |key: &str| doc.get(key).and_then(Value::as_u64).unwrap_or(0);
    (
        doc.get("consent")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        QuitStops {
            exited_on_term: count("exitedOnTerm"),
            killed: count("killed"),
        },
    )
}

pub fn take_quit_stops(data_dir: &Path, consent: &str) -> QuitStops {
    let path = data_dir.join(QUIT_STOPS_FILE);
    let (saved_consent, stops) = read_quit_stops(&path);
    let _ = std::fs::remove_file(&path);
    if consent.is_empty() || saved_consent != consent {
        return QuitStops::default();
    }
    ardia_telemetry::counts::add("program_after_update_quit_exits", stops.exited_on_term);
    ardia_telemetry::counts::add("program_after_update_quit_kills", stops.killed);
    stops
}

#[cfg(test)]
mod tests;
