use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ardia_state::ids::IdGen;
use ardia_state::persistence::session::{LoadOptions, SessionData};
use ardia_state::sync_engine::scope::{ScopeState, SyncRecord};
use ardia_state::{BrowserState, BrowserStore};
use serde_json::Value;

use super::adapters::DeviceDetails;
use super::keys::FileKeyStore;
use super::store::durable::{read_capped, read_regular_capped};
use super::vault::PlainFolders;
use super::{Durable, RealFs, SETTING_EDITS_REFUSED, SyncEngine};

struct CappedReads {
    cap: AtomicU64,
}

impl CappedReads {
    fn lower_to(&self, cap: u64) {
        self.cap.store(cap, Ordering::SeqCst);
    }
}

impl Durable for CappedReads {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        read_capped(path, self.read_cap())
    }
    fn read_regular(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        read_regular_capped(path, self.read_cap())
    }
    fn read_cap(&self) -> u64 {
        self.cap.load(Ordering::SeqCst)
    }
    fn list(&self, dir: &Path) -> std::io::Result<Vec<String>> {
        RealFs.list(dir)
    }
    fn exists(&self, path: &Path) -> bool {
        RealFs.exists(path)
    }
    fn create_dir(&self, path: &Path) -> std::io::Result<()> {
        RealFs.create_dir(path)
    }
    fn write_tmp(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        RealFs.write_tmp(path, bytes)
    }
    fn fsync(&self, path: &Path) -> std::io::Result<()> {
        RealFs.fsync(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        RealFs.rename(from, to)
    }
    fn fsync_dir(&self, dir: &Path) -> std::io::Result<()> {
        RealFs.fsync_dir(dir)
    }
    fn remove(&self, path: &Path) -> std::io::Result<()> {
        RealFs.remove(path)
    }
    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
        RealFs.remove_dir_all(path)
    }
    fn lock(&self, path: &Path) -> std::io::Result<Box<dyn Send + Sync>> {
        RealFs.lock(path)
    }
    fn ubiquitous(&self, _: &Path) -> bool {
        false
    }
}

const SMALL_CAP: u64 = 64 * 1024;

fn engine(data: &Path, fs: Arc<CappedReads>) -> Arc<SyncEngine> {
    let store = Arc::new(BrowserStore::in_memory(
        BrowserState::from_session(
            SessionData::fresh(LoadOptions::default()),
            1_795_000_000_000,
        ),
        IdGen::with_launch("capped"),
    ));
    let engine = SyncEngine::with_fs(
        data,
        true,
        store,
        None,
        Box::new(FileKeyStore::new(data)),
        Arc::new(PlainFolders),
        "Capped Mac".to_owned(),
        DeviceDetails::default(),
        fs,
    );
    engine.prepare();
    engine
}

fn set_up(
    cap: u64,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    Arc<CappedReads>,
    Arc<SyncEngine>,
) {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let fs = Arc::new(CappedReads {
        cap: AtomicU64::new(RealFs.read_cap()),
    });
    let on = engine(data.path(), fs.clone());
    on.turn_on(&folder.path().to_string_lossy()).unwrap();
    on.run_cycle_now(false, false);
    fs.lower_to(cap);
    (data, folder, fs, on)
}

fn bulky_scope(records: usize) -> ScopeState {
    let mut state = ScopeState::default();
    for n in 0..records {
        let value: String = (0..512)
            .map(|i| char::from(b'a' + ((i * 7 + n * 13) % 26) as u8))
            .collect();
        state.records.insert(
            format!("pin:bulk{n}"),
            SyncRecord {
                h: format!("0001790000000000-{n:04}-DEV1"),
                v: Value::String(value),
                o: ("DEV1".into(), 1),
            },
        );
    }
    state
}

fn pend_a_bulk_scope_change(engine: &SyncEngine) {
    engine
        .inner
        .lock()
        .scopes
        .insert("bulk".to_owned(), bulky_scope(400));
}

fn history_synced(engine: &SyncEngine) -> bool {
    engine
        .doc
        .lock()
        .types
        .get("history")
        .copied()
        .unwrap_or(true)
}

fn refused_counted() -> u64 {
    ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref())
        .get(SETTING_EDITS_REFUSED)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

#[test]
fn a_setting_beside_a_bulk_change_over_the_read_cap_survives_quit_and_relaunch() {
    let _quiet = crate::telemetry::test_client::quiet_unless_counting();
    let (data, _folder, fs, on) = set_up(SMALL_CAP);
    pend_a_bulk_scope_change(&on);
    on.queue_type_synced("history", false);
    assert!(on.setting_edits_saved());
    assert!(!history_synced(&on));
    assert!(!on.published().types["history"]);
    let drained = on.shutdown_by(std::time::Instant::now() + std::time::Duration::from_secs(5));
    assert!(drained.finished, "{drained:?}");
    drop(on);
    let relaunched = engine(data.path(), fs);
    assert!(
        !history_synced(&relaunched),
        "the accepted setting was lost after quit"
    );
    assert!(!relaunched.published().types["history"]);
}

#[test]
fn a_setting_whose_own_step_is_refused_is_never_shown_as_applied() {
    let _started = crate::telemetry::test_client::start_shared(true);
    refused_counted();
    let (data, _folder, fs, on) = set_up(SMALL_CAP);
    fs.lower_to(64);
    on.queue_type_synced("history", false);
    assert!(on.setting_edits_saved());
    assert!(history_synced(&on), "a refused setting stayed applied");
    assert!(
        on.published().types["history"],
        "a refused setting was shown as applied"
    );
    assert_eq!(refused_counted(), 1);
    fs.lower_to(SMALL_CAP);
    on.queue_type_synced("history", false);
    assert!(on.setting_edits_saved());
    assert!(!history_synced(&on));
    assert!(!on.published().types["history"]);
    assert_eq!(refused_counted(), 0);
    drop(on);
    let relaunched = engine(data.path(), fs);
    assert!(!history_synced(&relaunched));
}
