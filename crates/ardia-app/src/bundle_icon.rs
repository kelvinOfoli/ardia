use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

pub const WRITTEN_KEY: &str = "ACAppIconWritten";
pub const CUSTOM_ICON_FILE: &str = "Icon\r";
pub const WRITTEN_LIMIT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disk {
    None,
    Ours(String),
    Foreign,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Keep,
    Write,
    Clear,
}

pub fn step(shown: &str, disk: &Disk, chosen: bool) -> Step {
    match (shown, disk) {
        ("default", Disk::Ours(_)) => Step::Clear,
        ("default", _) => Step::Keep,
        (_, Disk::Ours(id)) if id == shown => Step::Keep,
        (_, Disk::Ours(_)) | (_, Disk::None) => Step::Write,
        (_, Disk::Foreign) if chosen => Step::Write,
        (_, Disk::Foreign) => Step::Keep,
    }
}

pub fn state(shown: &str, disk: &Disk) -> &'static str {
    match (shown, disk) {
        ("default", Disk::Ours(_)) => "missing",
        (_, Disk::Foreign) => "other",
        ("default", _) => "default",
        (_, Disk::Ours(id)) if id == shown => "picked",
        _ => "missing",
    }
}

pub const ENGINE_HELPERS: &str =
    "Contents/Frameworks/Chromium Framework.framework/Versions/Current/Helpers";

pub fn alert_helpers(app: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(app.join(ENGINE_HELPERS)) else {
        return Vec::new();
    };
    let mut helpers: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("Alerts).app"))
                && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        })
        .collect();
    helpers.sort();
    helpers
}

pub fn helper_written_key(helper: &Path) -> String {
    let name = helper
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("helper");
    let slug: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!("{WRITTEN_KEY}.{slug}")
}

pub fn custom_icon_path(bundle: &Path) -> PathBuf {
    bundle.join(CUSTOM_ICON_FILE)
}

pub fn has_custom_icon(bundle: &Path) -> bool {
    custom_icon_path(bundle).exists()
}

pub fn fingerprint(bundle: &Path) -> Option<String> {
    let file = custom_icon_path(bundle);
    if !file.exists() {
        return None;
    }
    let mut fork = file.into_os_string();
    fork.push("/..namedfork/rsrc");
    let bytes = std::fs::read(fork).ok().filter(|b| !b.is_empty())?;
    Some(
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

pub fn disk_of(fingerprint: Option<&str>, written: &[(String, String)]) -> Disk {
    let Some(current) = fingerprint else {
        return Disk::None;
    };
    match written.iter().rev().find(|(fp, _)| fp == current) {
        Some((_, id)) => Disk::Ours(id.clone()),
        None => Disk::Foreign,
    }
}

pub fn remembered(
    written: &[(String, String)],
    fingerprint: &str,
    id: &str,
) -> Vec<(String, String)> {
    let mut kept: Vec<(String, String)> = written
        .iter()
        .filter(|(fp, _)| fp != fingerprint)
        .cloned()
        .collect();
    kept.push((fingerprint.to_owned(), id.to_owned()));
    let extra = kept.len().saturating_sub(WRITTEN_LIMIT);
    kept.drain(..extra);
    kept
}

pub trait IconDisk: Send + Sync {
    fn written(&self) -> Vec<(String, String)>;
    fn remember(&self, written: Vec<(String, String)>);
    fn fingerprint(&self) -> Option<String>;
    fn writable(&self) -> bool;
    fn set_icon(&self, id: Option<&str>) -> bool;
}

#[derive(Default)]
struct Queue {
    latest: u64,
    pending_chosen: bool,
}

pub struct BundleIconWriter {
    disk: Arc<dyn IconDisk>,
    queue: Mutex<Queue>,
    work: Mutex<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Synced {
    pub step: Step,
    pub ok: bool,
}

impl BundleIconWriter {
    pub fn new(disk: Arc<dyn IconDisk>) -> Arc<Self> {
        Arc::new(BundleIconWriter {
            disk,
            queue: Mutex::new(Queue::default()),
            work: Mutex::new(()),
        })
    }

    fn disk_now(&self) -> Disk {
        disk_of(self.disk.fingerprint().as_deref(), &self.disk.written())
    }

    pub fn state_now(&self, shown: &str) -> &'static str {
        let _turn = self.work.lock().unwrap_or_else(|p| p.into_inner());
        state(shown, &self.disk_now())
    }

    fn ticket(&self, chosen: bool) -> u64 {
        let mut queue = self.queue.lock().unwrap_or_else(|p| p.into_inner());
        queue.latest += 1;
        queue.pending_chosen |= chosen;
        queue.latest
    }

    fn claim(&self, ticket: u64) -> Option<bool> {
        let mut queue = self.queue.lock().unwrap_or_else(|p| p.into_inner());
        if ticket != queue.latest {
            return None;
        }
        Some(std::mem::take(&mut queue.pending_chosen))
    }

    pub fn sync_now(&self, ticket: u64, shown: &str) -> Option<Synced> {
        let _turn = self.work.lock().unwrap_or_else(|p| p.into_inner());
        let chosen = self.claim(ticket)?;
        let step = step(shown, &self.disk_now(), chosen);
        let can_write = step == Step::Keep || self.disk.writable();
        let ok = match step {
            Step::Keep => true,
            Step::Write => {
                let ok = can_write && self.disk.set_icon(Some(shown));
                if ok && let Some(written) = self.disk.fingerprint() {
                    self.disk
                        .remember(remembered(&self.disk.written(), &written, shown));
                }
                ok
            }
            Step::Clear => can_write && self.disk.set_icon(None),
        };
        if !ok && can_write {
            log::warn!(
                "couldn't {} the {shown} app icon on the bundle; Finder keeps the one it shows",
                if step == Step::Clear { "remove" } else { "set" }
            );
        }
        Some(Synced { step, ok })
    }

    pub fn sync(self: &Arc<Self>, shown: &str, chosen: bool) {
        let ticket = self.ticket(chosen);
        let me = Arc::clone(self);
        let shown = shown.to_owned();
        let carried = crate::counted::carried();
        let spawned = std::thread::Builder::new()
            .name("ardia-bundle-icon".into())
            .spawn(move || {
                let _counting = carried.enter();
                me.sync_now(ticket, &shown);
            });
        if let Err(problem) = spawned {
            log::warn!("the bundle icon sync didn't start: {problem}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_states_match_the_old_writer() {
        let ours = |id: &str| Disk::Ours(id.into());
        assert_eq!(step("default", &ours("plum"), false), Step::Clear);
        assert_eq!(step("default", &Disk::None, true), Step::Keep);
        assert_eq!(step("default", &Disk::Foreign, true), Step::Keep);
        assert_eq!(step("plum", &ours("plum"), false), Step::Keep);
        assert_eq!(step("plum", &ours("noir"), false), Step::Write);
        assert_eq!(step("plum", &Disk::None, false), Step::Write);
        assert_eq!(step("plum", &Disk::Foreign, false), Step::Keep);
        assert_eq!(step("plum", &Disk::Foreign, true), Step::Write);
        assert_eq!(state("default", &ours("plum")), "missing");
        assert_eq!(state("default", &Disk::Foreign), "other");
        assert_eq!(state("plum", &Disk::Foreign), "other");
        assert_eq!(state("default", &Disk::None), "default");
        assert_eq!(state("plum", &ours("plum")), "picked");
        assert_eq!(state("plum", &ours("noir")), "missing");
        assert_eq!(state("plum", &Disk::None), "missing");
    }

    #[test]
    fn the_engines_alert_helpers_are_found_and_keep_their_own_records() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Ardia.app");
        let helpers = app.join(ENGINE_HELPERS);
        for name in [
            "Chromium Helper.app",
            "Chromium Helper (Alerts).app",
            "Chromium Helper (Aperitif Alerts).app",
            "Chromium Helper (GPU).app",
        ] {
            std::fs::create_dir_all(helpers.join(name)).unwrap();
        }
        std::fs::write(helpers.join("Fake (Alerts).app"), b"").unwrap();
        let found = alert_helpers(&app);
        assert_eq!(
            found,
            vec![
                helpers.join("Chromium Helper (Alerts).app"),
                helpers.join("Chromium Helper (Aperitif Alerts).app"),
            ]
        );
        assert_eq!(
            helper_written_key(&found[0]),
            "ACAppIconWritten.ChromiumHelperAlerts"
        );
        assert_ne!(helper_written_key(&found[0]), helper_written_key(&found[1]));
        assert!(alert_helpers(&dir.path().join("Missing.app")).is_empty());
    }

    #[test]
    fn remembered_fingerprints_keep_the_newest_32() {
        let mut written = Vec::new();
        for n in 0..40 {
            written = remembered(&written, &format!("fp{n}"), "plum");
        }
        assert_eq!(written.len(), WRITTEN_LIMIT);
        assert_eq!(written[0].0, "fp8");
        let again = remembered(&written, "fp8", "noir");
        assert_eq!(again.last(), Some(&("fp8".to_owned(), "noir".to_owned())));
        assert_eq!(again.len(), WRITTEN_LIMIT);
        assert_eq!(disk_of(Some("fp8"), &again), Disk::Ours("noir".into()));
        assert_eq!(disk_of(Some("zz"), &again), Disk::Foreign);
        assert_eq!(disk_of(None, &again), Disk::None);
    }

    struct FakeDisk {
        icon: Mutex<Option<String>>,
        written: Mutex<Vec<(String, String)>>,
        writable: bool,
    }

    impl IconDisk for FakeDisk {
        fn written(&self) -> Vec<(String, String)> {
            self.written.lock().unwrap().clone()
        }
        fn remember(&self, written: Vec<(String, String)>) {
            *self.written.lock().unwrap() = written;
        }
        fn fingerprint(&self) -> Option<String> {
            self.icon
                .lock()
                .unwrap()
                .as_ref()
                .map(|id| format!("fp-{id}"))
        }
        fn writable(&self) -> bool {
            self.writable
        }
        fn set_icon(&self, id: Option<&str>) -> bool {
            *self.icon.lock().unwrap() = id.map(str::to_owned);
            true
        }
    }

    fn fake(icon: Option<&str>, writable: bool) -> Arc<FakeDisk> {
        Arc::new(FakeDisk {
            icon: Mutex::new(icon.map(str::to_owned)),
            written: Mutex::new(Vec::new()),
            writable,
        })
    }

    #[test]
    fn a_pick_writes_owns_and_clears_only_its_own_icon() {
        let disk = fake(None, true);
        let writer = BundleIconWriter::new(disk.clone());
        let t = writer.ticket(true);
        assert_eq!(
            writer.sync_now(t, "plum"),
            Some(Synced {
                step: Step::Write,
                ok: true
            })
        );
        assert_eq!(writer.state_now("plum"), "picked");
        let t = writer.ticket(false);
        assert_eq!(
            writer.sync_now(t, "default").map(|s| s.step),
            Some(Step::Clear)
        );
        assert_eq!(*disk.icon.lock().unwrap(), None);
        assert_eq!(writer.state_now("default"), "default");
    }

    #[test]
    fn a_users_finder_icon_is_replaced_only_by_a_pick() {
        let disk = fake(Some("mine"), true);
        let writer = BundleIconWriter::new(disk);
        let t = writer.ticket(false);
        assert_eq!(writer.sync_now(t, "plum").map(|s| s.step), Some(Step::Keep));
        assert_eq!(writer.state_now("plum"), "other");
        let picked = writer.ticket(true);
        let launch = writer.ticket(false);
        assert_eq!(writer.sync_now(picked, "plum"), None, "a later sync wins");
        assert_eq!(
            writer.sync_now(launch, "plum").map(|s| s.step),
            Some(Step::Write),
            "the later sync keeps the pick's right to replace"
        );
    }

    #[test]
    fn a_read_only_install_is_left_alone() {
        let disk = fake(None, false);
        let writer = BundleIconWriter::new(disk.clone());
        let t = writer.ticket(true);
        assert_eq!(
            writer.sync_now(t, "plum"),
            Some(Synced {
                step: Step::Write,
                ok: false
            })
        );
        assert_eq!(*disk.icon.lock().unwrap(), None);
    }
}
