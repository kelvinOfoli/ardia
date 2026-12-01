use std::path::Path;
use std::sync::Arc;

use ardia_state::ProfileId;
use ardia_ui::host_data::{HostTopics, SyncDevice, SyncFolderState, SyncStatus, SyncedProfile};
use ardia_ui::sync_api::{SyncAction, SyncAnswer, SyncReply};

use super::SyncEngine;
use crate::coordinator::AppCoordinator;

type Waiter = Box<dyn FnOnce(Option<Arc<SyncEngine>>) + Send>;

#[derive(Clone, Debug, PartialEq)]
pub enum SyncChoice {
    Type(String, bool),
    Profile(ProfileId, bool),
    OpenTabs(ProfileId, bool),
    Stop,
}

#[derive(Default)]
struct ColdStart {
    done: parking_lot::Mutex<bool>,
    ready: parking_lot::Condvar,
}

impl ColdStart {
    fn is_done(&self) -> bool {
        *self.done.lock()
    }

    fn finish(&self) {
        *self.done.lock() = true;
        self.ready.notify_all();
    }

    fn wait_by(&self, deadline: std::time::Instant) -> bool {
        let mut done = self.done.lock();
        while !*done {
            if self.ready.wait_until(&mut done, deadline).timed_out() {
                return *done;
            }
        }
        true
    }
}

struct FinishColdStart(Arc<ColdStart>);

impl Drop for FinishColdStart {
    fn drop(&mut self) {
        self.0.finish();
    }
}

#[derive(Default)]
pub struct SyncInit {
    building: bool,
    closed: bool,
    waiters: Vec<Waiter>,
    choices: Vec<SyncChoice>,
    cold_start: Option<Arc<ColdStart>>,
}

impl SyncInit {
    pub fn building(&self) -> bool {
        self.building
    }
}

pub fn engine(coordinator: &AppCoordinator) -> Option<Arc<SyncEngine>> {
    if let Some(engine) = running(coordinator) {
        return Some(engine);
    }
    warm(coordinator);
    None
}

pub fn when_ready(
    coordinator: &AppCoordinator,
    then: impl FnOnce(Option<Arc<SyncEngine>>) + Send + 'static,
) {
    if !can_build(coordinator) && running(coordinator).is_none() {
        then(None);
        return;
    }
    let known = {
        let mut bridge = coordinator.bridge.lock();
        let known = bridge.sync_engine.clone();
        if known.is_none() {
            bridge.sync_init.waiters.push(Box::new(then));
            None
        } else {
            Some((known, then))
        }
    };
    match known {
        Some((engine, then)) => then(engine),
        None => warm(coordinator),
    }
}

pub fn choose(coordinator: &AppCoordinator, choice: SyncChoice) {
    let direct = {
        let mut bridge = coordinator.bridge.lock();
        if let Some(engine) = bridge.sync_engine.clone() {
            drop(bridge);
            apply_choice(&engine, choice);
            return;
        }
        if !bridge.sync_init.closed && can_build(coordinator) {
            bridge.sync_init.choices.push(choice);
            None
        } else {
            Some(choice)
        }
    };
    match direct {
        None => {
            ardia_telemetry::counts::count("sync_choices_held_for_cold_init");
            coordinator.signal.emit(HostTopics::SYNC);
            warm(coordinator);
        }
        Some(choice) => save_choices(coordinator, vec![choice]),
    }
}

fn apply_choice(engine: &Arc<SyncEngine>, choice: SyncChoice) {
    match choice {
        SyncChoice::Type(data_type, on) => engine.queue_type_synced(&data_type, on),
        SyncChoice::Profile(profile, on) => engine.queue_profile_synced(&profile, on),
        SyncChoice::OpenTabs(profile, on) => engine.queue_open_tabs_synced(&profile, on),
        SyncChoice::Stop => {}
    }
}

fn take_choices(coordinator: &AppCoordinator) -> Vec<SyncChoice> {
    std::mem::take(&mut coordinator.bridge.lock().sync_init.choices)
}

fn save_choices(coordinator: &AppCoordinator, choices: Vec<SyncChoice>) {
    let _ = save_choices_then(coordinator, choices, false);
}

fn save_choices_then(
    coordinator: &AppCoordinator,
    choices: Vec<SyncChoice>,
    closing: bool,
) -> (bool, Vec<SyncChoice>) {
    let Some(data_dir) = coordinator.config.data_dir.clone() else {
        return (true, Vec::new());
    };
    let building = coordinator.bridge.lock().sync_init.building;
    if choices.is_empty() && !(closing && building) {
        return (true, Vec::new());
    }
    write_choices(coordinator, &data_dir, &choices, closing)
}

fn write_choices(
    coordinator: &AppCoordinator,
    data_dir: &Path,
    choices: &[SyncChoice],
    closing: bool,
) -> (bool, Vec<SyncChoice>) {
    let key_store = super::keys::store_for(data_dir, coordinator.config.scratch);
    write_choices_remaining(
        &coordinator.store,
        Arc::from(key_store),
        Arc::new(super::store::RealFs),
        data_dir,
        choices,
        closing,
    )
}

#[cfg(test)]
pub(super) fn write_choices_on(
    browser: &Arc<ardia_state::BrowserStore>,
    key_store: Arc<dyn super::keys::KeyStore>,
    fs: Arc<dyn super::store::Durable>,
    data_dir: &Path,
    choices: &[SyncChoice],
    closing: bool,
) -> bool {
    write_choices_remaining(browser, key_store, fs, data_dir, choices, closing).0
}

fn write_choices_remaining(
    browser: &Arc<ardia_state::BrowserStore>,
    key_store: Arc<dyn super::keys::KeyStore>,
    fs: Arc<dyn super::store::Durable>,
    data_dir: &Path,
    choices: &[SyncChoice],
    closing: bool,
) -> (bool, Vec<SyncChoice>) {
    use super::store::{self, Txn};
    let outside = super::outside::EngineOutside::new(
        super::host::SyncHost::detached(browser.clone()),
        key_store,
        Arc::new(super::keys::KeyState::default()),
        super::vault::ubiquity(),
    );
    let key_for = |_: &str| None;
    let handle = match store::migrate::open(data_dir, fs.clone(), &key_for) {
        Ok(handle) => handle,
        Err(problem) => {
            log::warn!("[sync] a sync choice wasn't saved: {problem}");
            return (false, choices.to_vec());
        }
    };
    let mut saved = Ok(());
    let mut committed = 0usize;
    for choice in choices {
        let held = handle.lock();
        if store::migrate::deferred(fs.as_ref(), data_dir) {
            saved = match choice {
                SyncChoice::Stop => {
                    drop(held);
                    write_unmigrated(&handle, data_dir, fs.as_ref(), choice)
                }
                _ => write_unmigrated(&handle, data_dir, fs.as_ref(), choice),
            };
            if saved.is_err() {
                break;
            }
            committed += 1;
            continue;
        }
        drop(held);
        let mut sync = handle.lock();
        let base = sync.head().id;
        let mut doc = (*sync.head().doc).clone();
        let step = match choice {
            SyncChoice::Type(data_type, on) => {
                doc.types.insert(data_type.clone(), *on);
                sync.commit(
                    base,
                    Txn {
                        doc: Some(doc),
                        ..Txn::default()
                    },
                )
            }
            SyncChoice::Profile(profile, on) => {
                crate::profile_sync::mark_profile_synced(&mut doc, profile, *on);
                sync.commit(
                    base,
                    Txn {
                        doc: Some(doc),
                        ..Txn::default()
                    },
                )
            }
            SyncChoice::OpenTabs(profile, on) => {
                crate::profile_sync::mark_open_tabs_synced(&mut doc, profile, *on);
                sync.commit(
                    base,
                    Txn {
                        doc: Some(doc),
                        ..Txn::default()
                    },
                )
            }
            SyncChoice::Stop if !doc.enabled => Ok(base),
            SyncChoice::Stop => {
                let mut off = ardia_state::sync::SyncDoc {
                    folder: doc.folder.take(),
                    types: std::mem::take(&mut doc.types),
                    ..ardia_state::sync::SyncDoc::default()
                };
                super::commits::carry_legacy_markers(&doc, &mut off);
                sync.stop(base, off, None)
            }
        };
        {
            let now = sync.head().doc.clone();
            match now.enabled {
                true => outside.using(now.device_id.as_deref(), now.folder.as_deref()),
                false => outside.using(None, None),
            }
        }
        sync.run_effects(&outside, false);
        if let Err(problem) = step {
            saved = Err(problem.to_string());
            break;
        }
        committed += 1;
    }
    if let Err(problem) = handle.lock().flush_acks() {
        log::warn!("[sync] a finished sync step wasn't recorded: {problem}");
        if saved.is_ok() {
            saved = Err(problem.to_string());
        }
    }
    if closing {
        handle.lock().close();
    }
    match &saved {
        Ok(()) if committed > 0 => {
            ardia_telemetry::counts::add("sync_choices_saved_at_quit", committed as u64)
        }
        Ok(()) => {}
        Err(problem) => log::warn!("[sync] a sync choice wasn't saved: {problem}"),
    }
    (saved.is_ok(), choices[committed..].to_vec())
}

fn write_unmigrated(
    handle: &super::store::StoreHandle,
    data_dir: &Path,
    fs: &dyn super::store::Durable,
    choice: &SyncChoice,
) -> Result<(), String> {
    let dir = ardia_state::DataDir::new(data_dir);
    let mut doc = ardia_state::persistence::documents::load_sync(&dir);
    match choice {
        SyncChoice::Type(data_type, on) => {
            doc.types.insert(data_type.clone(), *on);
        }
        SyncChoice::Profile(profile, on) => {
            crate::profile_sync::mark_profile_synced(&mut doc, profile, *on);
        }
        SyncChoice::OpenTabs(profile, on) => {
            crate::profile_sync::mark_open_tabs_synced(&mut doc, profile, *on);
        }
        SyncChoice::Stop => {
            let off = ardia_state::sync::SyncDoc {
                folder: doc.folder.take(),
                types: std::mem::take(&mut doc.types),
                ..ardia_state::sync::SyncDoc::default()
            };
            return super::store::migrate::stop_unmigrated(handle, data_dir, fs, off, None)
                .map(|_| ())
                .map_err(|problem| problem.to_string());
        }
    }
    ardia_state::persistence::documents::save_sync(&dir, &doc)
        .map(|_| ())
        .map_err(|problem| problem.to_string())
}

fn preview_choices(coordinator: &AppCoordinator, status: &mut SyncStatus) {
    for choice in &coordinator.bridge.lock().sync_init.choices {
        match choice {
            SyncChoice::Type(data_type, on) => {
                status.data_types.insert(data_type.clone(), *on);
            }
            SyncChoice::Profile(profile, on) => {
                if let Some(link) = status
                    .profiles
                    .iter_mut()
                    .find(|link| link.profile_id == *profile)
                {
                    link.enabled = *on;
                }
            }
            SyncChoice::OpenTabs(..) => {}
            SyncChoice::Stop => {
                status.enabled = false;
                status.folder_state = SyncFolderState::Unset;
            }
        }
    }
}

pub(crate) fn can_build(coordinator: &AppCoordinator) -> bool {
    !coordinator.is_shutting_down() && coordinator.config.data_dir.is_some()
}

fn warm(coordinator: &AppCoordinator) {
    if !can_build(coordinator) {
        answer_waiters(coordinator, None);
        return;
    }
    let Some(data_dir) = coordinator.config.data_dir.clone() else {
        return;
    };
    let cold_start = Arc::new(ColdStart::default());
    {
        let mut bridge = coordinator.bridge.lock();
        if bridge.sync_init.closed
            || !can_build(coordinator)
            || bridge.sync_engine.is_some()
            || bridge.sync_init.building
        {
            return;
        }
        bridge.sync_init.building = true;
        bridge.sync_init.cold_start = Some(cold_start.clone());
    }
    let scratch = coordinator.config.scratch;
    let store = coordinator.store.clone();
    let me = coordinator.weak();
    let consent = ardia_telemetry::counts::consent_in_scope();
    let finish = FinishColdStart(cold_start);
    let spawned = std::thread::Builder::new()
        .name("ardia-sync-init".into())
        .spawn(move || {
            let _finish = finish;
            let started = std::time::Instant::now();
            let engine = SyncEngine::new(&data_dir, scratch, store.clone(), Some(me.clone()));
            ardia_telemetry::counts::counting_under(consent.clone(), || engine.prepare());
            let shared =
                crate::shared_folders::SharedFolders::new(&data_dir, scratch, store, me.clone());
            ardia_telemetry::counts::add_for(
                consent.as_ref(),
                "sync_cold_init_ms",
                started.elapsed().as_millis().min(u128::from(u32::MAX)) as u64,
            );
            ardia_telemetry::counts::add_for(consent.as_ref(), "sync_cold_inits", 1);
            if let Some(coordinator) = me.upgrade() {
                coordinator.post(move |coordinator| install(coordinator, engine, shared));
            }
        });
    if let Err(problem) = spawned {
        log::warn!("[sync] sync couldn't start in the background: {problem}");
        let mut bridge = coordinator.bridge.lock();
        bridge.sync_init.building = false;
        bridge.sync_init.cold_start = None;
        drop(bridge);
        let held = take_choices(coordinator);
        save_choices(coordinator, held);
        answer_waiters(coordinator, None);
    }
}

fn answer_waiters(coordinator: &AppCoordinator, engine: Option<Arc<SyncEngine>>) {
    let waiters = std::mem::take(&mut coordinator.bridge.lock().sync_init.waiters);
    for waiter in waiters {
        waiter(engine.clone());
    }
}

fn install(
    coordinator: &AppCoordinator,
    engine: Arc<SyncEngine>,
    shared: Arc<crate::shared_folders::SharedFolders>,
) {
    let (known, closed) = {
        let mut bridge = coordinator.bridge.lock();
        bridge.sync_init.building = false;
        (bridge.sync_engine.clone(), bridge.sync_init.closed)
    };
    if known.is_some() || closed || coordinator.is_shutting_down() {
        let held = take_choices(coordinator);
        match &known {
            Some(running) => held
                .into_iter()
                .for_each(|choice| apply_choice(running, choice)),
            None => save_choices(coordinator, held),
        }
        answer_waiters(coordinator, known);
        return;
    }
    let me = coordinator.weak();
    engine.set_sink(Box::new(move |_| {
        if let Some(coordinator) = me.upgrade() {
            coordinator.signal.emit(HostTopics::SYNC);
        }
    }));
    let held = {
        let mut bridge = coordinator.bridge.lock();
        bridge.sync_engine = Some(engine.clone());
        bridge.shared_folders = Some(shared.clone());
        std::mem::take(&mut bridge.sync_init.choices)
    };
    for choice in held {
        apply_choice(&engine, choice);
    }
    super::recovery_kit::remove_temporary_kits_in_background();
    shared.start();
    watch_store(coordinator, &engine);
    engine.start_loop();
    coordinator.signal.emit(HostTopics::SYNC);
    answer_waiters(coordinator, Some(engine));
}

pub fn running(coordinator: &AppCoordinator) -> Option<Arc<SyncEngine>> {
    coordinator.bridge.lock().sync_engine.clone()
}

pub fn shutdown(coordinator: &AppCoordinator) -> bool {
    shutdown_within(coordinator, crate::sync_engine::QUIT_WAIT)
}

pub fn shutdown_within(coordinator: &AppCoordinator, wait: std::time::Duration) -> bool {
    shutdown_by(coordinator, std::time::Instant::now() + wait).succeeded
}

pub fn shutdown_by(
    coordinator: &AppCoordinator,
    deadline: std::time::Instant,
) -> ardia_state::settled::Settled {
    use ardia_state::settled::Settled;
    let cold_start = {
        let mut bridge = coordinator.bridge.lock();
        bridge.sync_init.closed = true;
        bridge.sync_init.cold_start.clone()
    };
    if let Some(engine) = running(coordinator) {
        engine.host().stop_waiting_for_main();
    }
    let built_in_time = cold_start_finished_by(
        cold_start.as_deref(),
        leaving_time_to_save_choices(deadline),
        false,
    )
    .finished;
    let held = take_choices(coordinator);
    let (mut choices_saved, remaining) = save_choices_then(coordinator, held, true);
    let cold_start_settled = if built_in_time {
        Settled::DONE
    } else {
        let late = cold_start_finished_by(cold_start.as_deref(), deadline, true);
        if late.finished {
            let (closed_ok, _) = save_choices_then(coordinator, remaining, true);
            choices_saved &= closed_ok;
        }
        late
    };
    let folders =
        shared_folders(coordinator).map_or(Settled::DONE, |shared| shared.stop_by(deadline));
    let engine = running(coordinator).map_or(Settled::DONE, |engine| engine.shutdown_by(deadline));
    Settled::of(true, choices_saved)
        .and(cold_start_settled)
        .and(folders)
        .and(engine)
}

pub const COLD_STARTS_PENDING_AT_QUIT: &str = "sync_cold_inits_pending_at_quit";
const CHOICES_SAVE_TIME: std::time::Duration = std::time::Duration::from_secs(1);

fn leaving_time_to_save_choices(deadline: std::time::Instant) -> std::time::Instant {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    deadline - CHOICES_SAVE_TIME.min(left / 2)
}

pub fn note_cold_start_at_quit(coordinator: &AppCoordinator) {
    let still_building = coordinator
        .bridge
        .lock()
        .sync_init
        .cold_start
        .as_ref()
        .is_some_and(|cold_start| !cold_start.is_done());
    if still_building {
        ardia_telemetry::counts::count(COLD_STARTS_PENDING_AT_QUIT);
    }
}

fn cold_start_finished_by(
    cold_start: Option<&ColdStart>,
    deadline: std::time::Instant,
    final_wait: bool,
) -> ardia_state::settled::Settled {
    use ardia_state::settled::Settled;
    let Some(cold_start) = cold_start else {
        return Settled::DONE;
    };
    if cold_start.wait_by(deadline) {
        Settled::DONE
    } else {
        if final_wait {
            log::warn!("[sync] sync was still getting ready at the quit deadline");
        }
        Settled::RUNNING
    }
}

pub fn shared_folders(
    coordinator: &AppCoordinator,
) -> Option<Arc<crate::shared_folders::SharedFolders>> {
    coordinator.bridge.lock().shared_folders.clone()
}

fn watch_store(coordinator: &AppCoordinator, engine: &Arc<SyncEngine>) {
    use ardia_state::actions::Topics;
    let previous = parking_lot::Mutex::new(coordinator.store.snapshot());
    let weak = Arc::downgrade(engine);
    let shared = shared_folders(coordinator).map(|s| Arc::downgrade(&s));
    let topics = Topics::TABS
        | Topics::BOOKMARKS
        | Topics::SETTINGS
        | Topics::PROFILES
        | Topics::GROUPS
        | Topics::WINDOWS
        | Topics::PINS
        | Topics::FOCUS;
    let subscription =
        coordinator
            .store
            .subscribe(ardia_state::Interest::Topics(topics), move |update| {
                if let Some(shared) = shared.as_ref().and_then(std::sync::Weak::upgrade)
                    && update
                        .changes
                        .topics
                        .intersects(Topics::TABS | Topics::GROUPS | Topics::WINDOWS | Topics::FOCUS)
                {
                    shared.note_store_change();
                }
                let Some(engine) = weak.upgrade() else { return };
                let prev = std::mem::replace(&mut *previous.lock(), update.state.clone());
                engine.note_pin_choices(&prev, &update.state);
                if !engine.enabled() {
                    return;
                }
                let closes = super::adapters::pinned::open_tabs::closed_open_tabs(
                    &prev,
                    &update.state,
                    engine.host().quitting(),
                );
                engine.record_open_tab_closes(&closes);
                let edited = update.changes.topics.intersects(
                    Topics::BOOKMARKS | Topics::SETTINGS | Topics::PROFILES | Topics::GROUPS,
                );
                if edited {
                    engine.note_store_edit();
                }
            });
    std::mem::forget(subscription);
}

pub fn status(coordinator: &AppCoordinator) -> SyncStatus {
    let mut base = coordinator.bridge.lock().sync_status.clone();
    if let Some(shared) = shared_folders(coordinator) {
        base.shared_folders = shared.statuses();
    }
    let Some(engine) = running(coordinator) else {
        preview_choices(coordinator, &mut base);
        return base;
    };
    let published = engine.published();
    let fallback = if base.folder == published.folder {
        (base.folder_state.clone(), base.folder_exists)
    } else {
        (SyncFolderState::Reachable, published.folder.is_some())
    };
    let (probed_state, folder_exists) =
        crate::sync_status::probed_folder(coordinator, published.folder.as_deref(), fallback);
    let folder_state = if published.enabled {
        probed_state
    } else {
        SyncFolderState::Unset
    };
    let mut status = SyncStatus {
        loaded: base.loaded,
        enabled: published.enabled,
        joining: published.joining,
        folder: published.folder.clone(),
        folder_exists,
        folder_state,
        device_id: published.device_id.clone(),
        last_synced_at: published.last_synced_at,
        setup_at: published.setup_at,
        data_types: published.types.clone(),
        profiles: published
            .profiles
            .iter()
            .map(|(profile_id, enabled)| SyncedProfile {
                profile_id: profile_id.clone(),
                enabled: *enabled,
            })
            .collect(),
        devices: published
            .view
            .devices
            .iter()
            .map(|d| SyncDevice {
                id: d.id.clone(),
                name: d.name.clone(),
                current: d.current,
                last_seen: d.last_seen,
                kind: d.kind,
                receives_tabs: d.receives_tabs,
                version: d.version.clone(),
                os: d.os.clone(),
            })
            .collect::<Vec<_>>(),
        errors: base.errors.clone(),
        engine: published.view.clone(),
        shared_folders: base.shared_folders.clone(),
    };
    if status.devices.is_empty() {
        status.devices = base.devices;
    }
    status
}

pub fn action(coordinator: &AppCoordinator, action: SyncAction) -> SyncReply {
    if matches!(action, SyncAction::Stop { .. })
        && running(coordinator).is_none()
        && can_build(coordinator)
    {
        coordinator
            .bridge
            .lock()
            .sync_init
            .choices
            .push(SyncChoice::Stop);
        ardia_telemetry::counts::count("sync_choices_held_for_cold_init");
    }
    let (sender, reply) = futures::channel::oneshot::channel();
    when_ready(coordinator, move |engine| {
        let Some(engine) = engine else {
            let _ = sender.send(SyncAnswer::Failed(
                "Sync isn’t available in this build.".to_owned(),
            ));
            return;
        };
        let carried = crate::counted::carried();
        let spawned = std::thread::Builder::new()
            .name("ardia-sync-action".into())
            .spawn(move || {
                let _counting = carried.enter();
                let answer = super::actions::run(&engine, action);
                engine.publish(None);
                let _ = sender.send(answer);
            });
        if let Err(problem) = spawned {
            log::warn!("[sync] the sync action couldn't start: {problem}");
        }
    });
    reply
}
