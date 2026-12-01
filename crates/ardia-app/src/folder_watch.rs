use std::sync::Arc;

pub type OnChange = Box<dyn Fn(Vec<String>) + Send + Sync>;

pub fn resolved(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| trimmed(path).to_owned())
}

fn separated(rest: &str) -> bool {
    rest.starts_with('/') || (cfg!(windows) && rest.starts_with('\\'))
}

fn trimmed(path: &str) -> &str {
    if cfg!(windows) {
        path.trim_end_matches(['/', '\\'])
    } else {
        path.trim_end_matches('/')
    }
}

pub fn touches(changed: &str, root: &str) -> bool {
    changed == root
        || changed.strip_prefix(root).is_some_and(separated)
        || root.strip_prefix(changed).is_some_and(separated)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Root {
    watched: String,
    real: String,
    stream: String,
}

impl Root {
    fn new(watched: String) -> Root {
        let (stream, real) = existing_ancestor(trimmed(&watched));
        Root {
            stream,
            real,
            watched,
        }
    }
}

fn existing_ancestor(path: &str) -> (String, String) {
    let full = std::path::Path::new(path);
    let mut at = full;
    while std::fs::symlink_metadata(at).is_err() {
        match at.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => at = parent,
            _ => break,
        }
    }
    let stream = resolved(&at.to_string_lossy());
    let rest = full.strip_prefix(at).unwrap_or(std::path::Path::new(""));
    let real = if rest.as_os_str().is_empty() {
        stream.clone()
    } else {
        std::path::Path::new(&stream)
            .join(rest)
            .to_string_lossy()
            .into_owned()
    };
    (stream, real)
}

fn stream_paths(roots: &[Root]) -> Vec<String> {
    let mut paths: Vec<String> = roots.iter().map(|r| r.stream.clone()).collect();
    paths.sort();
    paths.dedup();
    paths
}

impl Root {
    fn touched_by(&self, changed: &str) -> bool {
        touches(changed, &self.real)
            && (!self.real.strip_prefix(changed).is_some_and(separated)
                || std::fs::symlink_metadata(&self.real).is_ok())
    }
}

fn hits(roots: &[Root], changed: &[String]) -> Vec<String> {
    roots
        .iter()
        .filter(|root| changed.iter().any(|path| root.touched_by(trimmed(path))))
        .map(|root| root.watched.clone())
        .collect()
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2_foundation::{NSArray, NSString};
    use parking_lot::Mutex;
    use std::ffi::{CStr, c_char, c_void};

    type Stream = *mut c_void;
    type Queue = *mut c_void;
    type Callback = extern "C" fn(Stream, *mut c_void, usize, *mut c_void, *const u32, *const u64);
    type Work = extern "C" fn(*mut c_void);

    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    struct Context {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
    }

    const SINCE_NOW: u64 = u64::MAX;
    const NO_DEFER: u32 = 0x02;
    const WATCH_ROOT: u32 = 0x04;
    const FILE_EVENTS: u32 = 0x10;
    const LATENCY: f64 = 0.2;

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventStreamCreate(
            allocator: *const c_void,
            callback: Callback,
            context: *mut Context,
            paths: *const c_void,
            since: u64,
            latency: f64,
            flags: u32,
        ) -> Stream;
        fn FSEventStreamSetDispatchQueue(stream: Stream, queue: Queue);
        fn FSEventStreamStart(stream: Stream) -> u8;
        fn FSEventStreamStop(stream: Stream);
        fn FSEventStreamInvalidate(stream: Stream);
        fn FSEventStreamRelease(stream: Stream);
        fn FSEventStreamGetLatestEventId(stream: Stream) -> u64;
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> Queue;
        fn dispatch_async_f(queue: *const DispatchQueue, context: *mut c_void, work: Work);
        fn dispatch_sync_f(queue: *const DispatchQueue, context: *mut c_void, work: Work);
        fn dispatch_release(object: *mut c_void);
    }

    struct Inner {
        queue: usize,
        on_change: OnChange,
        state: Mutex<State>,
    }

    struct State {
        stream: usize,
        last_event: u64,
        roots: Vec<Root>,
    }

    pub struct FolderWatcher {
        inner: *const Inner,
    }

    unsafe impl Send for FolderWatcher {}
    unsafe impl Sync for FolderWatcher {}

    type Job = Box<dyn FnOnce(&Inner) + Send>;

    struct Posted {
        inner: *const Inner,
        job: Job,
    }

    thread_local! {
        static ON_QUEUE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn on_queue<T>(run: impl FnOnce() -> T) -> T {
        let was = ON_QUEUE.with(|q| q.replace(true));
        let out = run();
        ON_QUEUE.with(|q| q.set(was));
        out
    }

    extern "C" fn run_posted(context: *mut c_void) {
        let posted = unsafe { Box::from_raw(context as *mut Posted) };
        let inner = unsafe { &*posted.inner };
        on_queue(|| (posted.job)(inner));
    }

    extern "C" fn release_inner(context: *mut c_void) {
        drop(unsafe { Arc::from_raw(context as *const Inner) });
    }

    extern "C" fn changed(
        _stream: Stream,
        info: *mut c_void,
        count: usize,
        paths: *mut c_void,
        _flags: *const u32,
        _ids: *const u64,
    ) {
        if info.is_null() || paths.is_null() {
            return;
        }
        let inner = unsafe { &*(info as *const Inner) };
        let paths = paths as *const *const c_char;
        let changed: Vec<String> = (0..count)
            .filter_map(|i| {
                let path = unsafe { *paths.add(i) };
                (!path.is_null()).then(|| {
                    unsafe { CStr::from_ptr(path) }
                        .to_string_lossy()
                        .into_owned()
                })
            })
            .collect();
        let hit = hits(&inner.state.lock().roots, &changed);
        if !hit.is_empty() {
            on_queue(|| (inner.on_change)(hit));
        }
    }

    fn stop_stream(state: &mut State) {
        if state.stream == 0 {
            return;
        }
        let stream = state.stream as Stream;
        unsafe {
            let latest = FSEventStreamGetLatestEventId(stream);
            if latest != 0 {
                state.last_event = latest;
            }
            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
        }
        state.stream = 0;
    }

    fn restart(inner: &Inner, state: &mut State) {
        stop_stream(state);
        if state.roots.is_empty() {
            return;
        }
        let names: Vec<_> = stream_paths(&state.roots)
            .iter()
            .map(|path| NSString::from_str(path))
            .collect();
        let array = NSArray::from_retained_slice(&names);
        let mut context = Context {
            version: 0,
            info: inner as *const Inner as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                changed,
                &mut context,
                &*array as *const NSArray<NSString> as *const c_void,
                state.last_event,
                LATENCY,
                FILE_EVENTS | WATCH_ROOT | NO_DEFER,
            )
        };
        if stream.is_null() {
            return;
        }
        unsafe {
            FSEventStreamSetDispatchQueue(stream, inner.queue as Queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                return;
            }
        }
        state.stream = stream as usize;
    }

    impl FolderWatcher {
        pub fn new(on_change: OnChange) -> FolderWatcher {
            let queue = unsafe {
                dispatch_queue_create(c"ardia.shared-folders.watch".as_ptr(), std::ptr::null())
            };
            let inner = Arc::new(Inner {
                queue: queue as usize,
                on_change,
                state: Mutex::new(State {
                    stream: 0,
                    last_event: SINCE_NOW,
                    roots: Vec::new(),
                }),
            });
            FolderWatcher {
                inner: Arc::into_raw(inner),
            }
        }

        fn post(&self, wait: bool, job: impl FnOnce(&Inner) + Send + 'static) {
            let inner = unsafe { &*self.inner };
            if inner.queue == 0 {
                return;
            }
            let posted = Box::into_raw(Box::new(Posted {
                inner: self.inner,
                job: Box::new(job),
            })) as *mut c_void;
            unsafe {
                if wait {
                    dispatch_sync_f(inner.queue as *const DispatchQueue, posted, run_posted);
                } else {
                    dispatch_async_f(inner.queue as *const DispatchQueue, posted, run_posted);
                }
            }
        }

        pub fn watch(&self, paths: Vec<String>) {
            self.post(false, move |inner| {
                let next: Vec<Root> = paths.into_iter().map(Root::new).collect();
                let mut state = inner.state.lock();
                let same = next
                    .iter()
                    .map(|r| (&r.real, &r.stream))
                    .eq(state.roots.iter().map(|r| (&r.real, &r.stream)));
                let missing = state.stream == 0 && !next.is_empty();
                state.roots = next;
                if !same || missing {
                    restart(inner, &mut state);
                }
            });
        }

        pub fn stop(&self) {
            self.post(true, |inner| {
                let mut state = inner.state.lock();
                state.roots.clear();
                stop_stream(&mut state);
            });
        }

        pub fn flush(&self) {
            self.post(true, |_| {});
        }

        pub fn watching(&self) -> bool {
            let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let out = seen.clone();
            self.post(true, move |inner| {
                out.store(
                    inner.state.lock().stream != 0,
                    std::sync::atomic::Ordering::Release,
                )
            });
            seen.load(std::sync::atomic::Ordering::Acquire)
        }
    }

    impl Drop for FolderWatcher {
        fn drop(&mut self) {
            let queue = unsafe { &*self.inner }.queue;
            if queue == 0 {
                drop(unsafe { Arc::from_raw(self.inner) });
                return;
            }
            if ON_QUEUE.with(|q| q.get()) {
                let inner = unsafe { &*self.inner };
                let mut state = inner.state.lock();
                state.roots.clear();
                stop_stream(&mut state);
                drop(state);
                unsafe {
                    dispatch_async_f(
                        queue as *const DispatchQueue,
                        self.inner as *mut c_void,
                        release_inner,
                    )
                };
            } else {
                self.stop();
                drop(unsafe { Arc::from_raw(self.inner) });
            }
            unsafe { dispatch_release(queue as *mut c_void) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::sync::mpsc;

    use super::*;
    use notify::event::{AccessKind, AccessMode};
    use notify::{EventKind, RecursiveMode, Watcher};
    use parking_lot::Mutex;

    const FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    struct State {
        watcher: Option<notify::RecommendedWatcher>,
        streams: Vec<String>,
        roots: Vec<Root>,
    }

    enum Delivery {
        Hits(Vec<String>),
        Flush(mpsc::SyncSender<()>),
    }

    type Deliveries = mpsc::Sender<crate::counted::Counted<Delivery>>;

    struct Shared {
        roots: Mutex<Vec<Root>>,
        deliveries: Mutex<Option<Deliveries>>,
    }

    pub struct FolderWatcher {
        shared: Arc<Shared>,
        state: Mutex<State>,
    }

    thread_local! {
        static DELIVERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn counts(kind: EventKind) -> bool {
        match kind {
            EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
            EventKind::Access(_) => false,
            _ => true,
        }
    }

    fn noticed(shared: &Shared, event: notify::Result<notify::Event>) {
        let event = match event {
            Ok(event) => event,
            Err(problem) => {
                log::warn!("[watch] a watched folder reported a problem: {problem}");
                return;
            }
        };
        if !counts(event.kind) {
            return;
        }
        let changed: Vec<String> = event
            .paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let hit = hits(&shared.roots.lock(), &changed);
        if hit.is_empty() {
            return;
        }
        if let Some(deliveries) = shared.deliveries.lock().as_ref() {
            let _ = deliveries.send(crate::counted::Counted::new(Delivery::Hits(hit)));
        }
    }

    fn deliver_each(
        on_change: OnChange,
        deliveries: mpsc::Receiver<crate::counted::Counted<Delivery>>,
    ) {
        for delivery in deliveries {
            delivery.run(|delivery| match delivery {
                Delivery::Hits(hit) => {
                    DELIVERING.with(|d| d.set(true));
                    on_change(hit);
                    DELIVERING.with(|d| d.set(false));
                }
                Delivery::Flush(done) => {
                    let _ = done.send(());
                }
            });
        }
    }

    impl FolderWatcher {
        pub fn new(on_change: OnChange) -> FolderWatcher {
            let (sender, receiver) = mpsc::channel();
            let started = crate::counted::thread_under(
                "ardia-folder-watch",
                crate::counted::token(),
                move || deliver_each(on_change, receiver),
            );
            if let Err(problem) = &started {
                log::warn!("[watch] folder changes can't be delivered: {problem}");
            }
            FolderWatcher {
                shared: Arc::new(Shared {
                    roots: Mutex::new(Vec::new()),
                    deliveries: Mutex::new(started.ok().map(|()| sender)),
                }),
                state: Mutex::new(State {
                    watcher: None,
                    streams: Vec::new(),
                    roots: Vec::new(),
                }),
            }
        }

        fn stop_streams(state: &mut State) {
            if let Some(watcher) = state.watcher.as_mut() {
                for stream in state.streams.drain(..) {
                    let _ = watcher.unwatch(std::path::Path::new(&stream));
                }
            }
            state.streams.clear();
            state.watcher = None;
        }

        fn restart(&self, state: &mut State) {
            Self::stop_streams(state);
            if state.roots.is_empty() {
                return;
            }
            let shared = Arc::downgrade(&self.shared);
            let made = notify::recommended_watcher(move |event| {
                if let Some(shared) = shared.upgrade() {
                    noticed(&shared, event);
                }
            });
            let mut watcher = match made {
                Ok(watcher) => watcher,
                Err(problem) => {
                    log::warn!("[watch] folders can't be watched: {problem}");
                    return;
                }
            };
            for stream in stream_paths(&state.roots) {
                match watcher.watch(std::path::Path::new(&stream), RecursiveMode::Recursive) {
                    Ok(()) => state.streams.push(stream),
                    Err(problem) => log::warn!("[watch] a folder can't be watched: {problem}"),
                }
            }
            if !state.streams.is_empty() {
                state.watcher = Some(watcher);
            }
        }

        pub fn watch(&self, paths: Vec<String>) {
            let next: Vec<Root> = paths.into_iter().map(Root::new).collect();
            let mut state = self.state.lock();
            let same = next
                .iter()
                .map(|r| (&r.real, &r.stream))
                .eq(state.roots.iter().map(|r| (&r.real, &r.stream)));
            let missing = state.watcher.is_none() && !next.is_empty();
            *self.shared.roots.lock() = next.clone();
            state.roots = next;
            if !same || missing {
                self.restart(&mut state);
            }
        }

        pub fn stop(&self) {
            let mut state = self.state.lock();
            state.roots.clear();
            self.shared.roots.lock().clear();
            Self::stop_streams(&mut state);
            drop(state);
            self.flush();
        }

        pub fn flush(&self) {
            if DELIVERING.with(|d| d.get()) {
                return;
            }
            let (done, flushed) = mpsc::sync_channel(1);
            let sent = self
                .shared
                .deliveries
                .lock()
                .as_ref()
                .is_some_and(|deliveries| {
                    deliveries
                        .send(crate::counted::Counted::new(Delivery::Flush(done)))
                        .is_ok()
                });
            if sent {
                let _ = flushed.recv_timeout(FLUSH_WAIT);
            }
        }

        pub fn watching(&self) -> bool {
            self.state.lock().watcher.is_some()
        }
    }

    impl Drop for FolderWatcher {
        fn drop(&mut self) {
            let mut state = self.state.lock();
            state.roots.clear();
            self.shared.roots.lock().clear();
            Self::stop_streams(&mut state);
            self.shared.deliveries.lock().take();
        }
    }
}

pub use platform::FolderWatcher;

#[cfg(test)]
pub(crate) const EVENT_CEILING: std::time::Duration = std::time::Duration::from_secs(90);

#[cfg(test)]
pub(crate) fn write_until_seen(
    mut write: impl FnMut(u64),
    mut seen: impl FnMut() -> bool,
    what: &str,
) {
    let started = std::time::Instant::now();
    let mut next_write = started;
    for touch in 0u64.. {
        if seen() {
            return;
        }
        assert!(
            started.elapsed() < EVENT_CEILING,
            "{what} within {EVENT_CEILING:?}"
        );
        if std::time::Instant::now() >= next_write {
            write(touch);
            next_write = std::time::Instant::now() + std::time::Duration::from_millis(250);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_change_matches_its_root_its_children_and_its_parents() {
        assert!(touches("/a/b", "/a/b"));
        assert!(touches("/a/b/c.webloc", "/a/b"));
        assert!(touches("/a", "/a/b"));
        assert!(!touches("/a/bc", "/a/b"));
        assert!(!touches("/a/b", "/a/bc"));
        let roots = vec![Root {
            watched: "/w/x".into(),
            real: "/r/x".into(),
            stream: "/r/x".into(),
        }];
        assert_eq!(hits(&roots, &["/r/x/one".into()]), vec!["/w/x".to_owned()]);
        assert!(hits(&roots, &["/r/y".into()]).is_empty());
    }

    #[test]
    fn writing_into_a_watched_folder_reports_that_folder() {
        let dir = std::env::temp_dir().join(format!("ardia-watch-{}", std::process::id()));
        let folder = dir.join("Shared");
        std::fs::create_dir_all(&folder).unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = parking_lot::Mutex::new(tx);
        let watcher = FolderWatcher::new(Box::new(move |paths| {
            let _ = tx.lock().send(paths);
        }));
        let watched = folder.to_str().unwrap().to_owned();
        watcher.watch(vec![watched.clone()]);
        assert!(watcher.watching());
        let mut got = None;
        write_until_seen(
            |touch| std::fs::write(folder.join("a.webloc"), touch.to_string()).unwrap(),
            || {
                got = rx.try_recv().ok();
                got.is_some()
            },
            "an event for the watched folder",
        );
        assert_eq!(got, Some(vec![watched.clone()]));
        watcher.watch(vec![watched]);
        assert!(watcher.watching());
        watcher.stop();
        assert!(!watcher.watching());
        while rx.try_recv().is_ok() {}
        std::fs::write(folder.join("b.webloc"), "y").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(800)).is_err());
        drop(watcher);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_change_handler_can_rewatch_and_flush_without_waiting_on_itself() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("plugins");
        std::fs::create_dir_all(&folder).unwrap();
        let other = dir.path().join("themes");
        std::fs::create_dir_all(&other).unwrap();
        let (tx, rx) = mpsc::channel();
        let tx = parking_lot::Mutex::new(tx);
        let slot: Arc<parking_lot::Mutex<Option<Arc<FolderWatcher>>>> = Arc::default();
        let inner = slot.clone();
        let other_path = other.to_str().unwrap().to_owned();
        let watcher = Arc::new(FolderWatcher::new(Box::new(move |paths| {
            if let Some(watcher) = inner.lock().clone() {
                watcher.watch(vec![other_path.clone()]);
                watcher.flush();
            }
            let _ = tx.lock().send(paths);
        })));
        *slot.lock() = Some(watcher.clone());
        watcher.watch(vec![folder.to_str().unwrap().to_owned()]);
        let mut got = None;
        write_until_seen(
            |touch| std::fs::write(folder.join("p.json"), touch.to_string()).unwrap(),
            || {
                got = rx.try_recv().ok();
                got.is_some()
            },
            "a change while the handler rewatches",
        );
        assert!(watcher.watching());
        let mut again = None;
        write_until_seen(
            |touch| std::fs::write(other.join("t.json"), touch.to_string()).unwrap(),
            || {
                again = rx.try_recv().ok();
                again.is_some()
            },
            "a change in the folder the handler switched to",
        );
        slot.lock().take();
        watcher.stop();
    }

    #[test]
    #[cfg(unix)]
    fn a_missing_folder_streams_from_its_nearest_parent_but_matches_only_itself() {
        let dir = std::env::temp_dir().join(format!("ardia-watch-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("config/plugins");
        let root = Root::new(missing.to_str().unwrap().to_owned());
        assert_eq!(root.stream, resolved(dir.to_str().unwrap()));
        assert_eq!(
            root.real,
            format!("{}/config/plugins", resolved(dir.to_str().unwrap()))
        );
        assert_eq!(stream_paths(&[root.clone(), root.clone()]).len(), 1);
        let beside = format!("{}/session.json", root.stream);
        assert!(hits(std::slice::from_ref(&root), &[beside]).is_empty());
        let ancestors = vec![root.stream.clone(), format!("{}/config", root.stream)];
        assert!(hits(std::slice::from_ref(&root), &ancestors).is_empty());
        let inside = format!("{}/agent-inbox/plugin.json", root.real);
        assert_eq!(
            hits(std::slice::from_ref(&root), &[inside]),
            vec![missing.to_str().unwrap().to_owned()]
        );
        std::fs::create_dir_all(&missing).unwrap();
        assert_eq!(
            hits(&[root], &ancestors[..1]),
            vec![missing.to_str().unwrap().to_owned()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_beside_a_missing_folder_are_ignored_until_it_appears() {
        let dir = std::env::temp_dir().join(format!("ardia-watch-appear-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("plugins");
        let (tx, rx) = mpsc::channel();
        let tx = parking_lot::Mutex::new(tx);
        let watcher = FolderWatcher::new(Box::new(move |paths| {
            let _ = tx.lock().send(paths);
        }));
        let watched = missing.to_str().unwrap().to_owned();
        watcher.watch(vec![watched.clone()]);
        assert!(watcher.watching());
        std::thread::sleep(Duration::from_millis(300));
        for n in 0..5 {
            std::fs::write(dir.join(format!("session-{n}.json")), "{}").unwrap();
        }
        assert!(rx.recv_timeout(Duration::from_millis(1200)).is_err());
        std::fs::create_dir_all(missing.join("demo")).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(10)).expect("no event");
        assert_eq!(got, vec![watched]);
        drop(watcher);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
