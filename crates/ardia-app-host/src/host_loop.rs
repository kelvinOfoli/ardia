use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::mem::offset_of;
use std::os::fd::RawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::time::Duration;

use ardia_engine::engine_api::{
    ARDIA_ENGINE_FD_READABLE, ARDIA_ENGINE_FD_WRITABLE, ARDIA_ENGINE_OK,
    ARDIA_ENGINE_SURFACE_WAYLAND, ARDIA_ENGINE_SURFACE_X11, ArdiaEngineApi, ArdiaEngineDisplay,
    PostTaskFn, UnwatchFdFn, WatchFdFn,
};
use gpui_platform::{ATTACHED_NEEDS_X11, FdInterest, HostLoop, HostWatch};

type Task = Box<dyn FnOnce()>;
type Ready = Box<dyn FnMut()>;

struct Watch {
    engine_watch: u64,
    ready: Option<Ready>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    tasks: HashMap<u64, Task>,
    watches: HashMap<u64, Watch>,
}

impl Registry {
    fn mint(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

fn context(id: u64) -> *mut c_void {
    id as usize as *mut c_void
}

fn id_of(context: *mut c_void) -> u64 {
    context as usize as u64
}

unsafe extern "C" fn run_task(context: *mut c_void) {
    let id = id_of(context);
    let task = REGISTRY.with(|registry| {
        registry
            .try_borrow_mut()
            .ok()
            .and_then(|mut registry| registry.tasks.remove(&id))
    });
    if let Some(task) = task
        && catch_unwind(AssertUnwindSafe(task)).is_err()
    {
        log::error!("a GPUI task panicked on the engine's loop");
    }
}

unsafe extern "C" fn fd_ready(context: *mut c_void, _fd: i32, _ready: u32) {
    let id = id_of(context);
    let taken = REGISTRY.with(|registry| {
        registry
            .try_borrow_mut()
            .ok()
            .and_then(|mut registry| registry.watches.get_mut(&id)?.ready.take())
    });
    let Some(mut ready) = taken else {
        return;
    };
    if catch_unwind(AssertUnwindSafe(&mut ready)).is_err() {
        log::error!("a GPUI fd callback panicked on the engine's loop");
    }
    REGISTRY.with(|registry| {
        if let Ok(mut registry) = registry.try_borrow_mut()
            && let Some(watch) = registry.watches.get_mut(&id)
            && watch.ready.is_none()
        {
            watch.ready = Some(ready);
        }
    });
}

fn interest_bits(interest: FdInterest) -> u32 {
    let mut bits = 0;
    if interest.readable {
        bits |= ARDIA_ENGINE_FD_READABLE;
    }
    if interest.writable {
        bits |= ARDIA_ENGINE_FD_WRITABLE;
    }
    bits
}

fn check_display(table: &ArdiaEngineApi) -> anyhow::Result<()> {
    let Some(display) = table.display else {
        return Ok(());
    };
    let display = unsafe { display() };
    if display.is_null() {
        return Ok(());
    }
    let size = unsafe { display.cast::<u32>().read() } as usize;
    if size < offset_of!(ArdiaEngineDisplay, name) {
        return Ok(());
    }
    let kind = unsafe { (*display).kind };
    if kind == ARDIA_ENGINE_SURFACE_WAYLAND {
        anyhow::bail!("the engine runs on Wayland and {ATTACHED_NEEDS_X11}");
    }
    if kind != ARDIA_ENGINE_SURFACE_X11 || size < offset_of!(ArdiaEngineDisplay, native_display) {
        return Ok(());
    }
    let name = unsafe { (*display).name };
    if name.is_null() {
        return Ok(());
    }
    let engine = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let ours = std::env::var("DISPLAY").unwrap_or_default();
    anyhow::ensure!(
        engine.is_empty() || engine == ours,
        "the engine draws on X display {engine:?} but the app would open {ours:?}"
    );
    Ok(())
}

pub struct TableLoop {
    post_task: PostTaskFn,
    watch_fd: WatchFdFn,
    unwatch_fd: UnwatchFdFn,
    stopped: Cell<bool>,
}

impl TableLoop {
    pub fn from_table(table: &ArdiaEngineApi) -> anyhow::Result<Rc<Self>> {
        let (Some(post_task), Some(watch_fd), Some(unwatch_fd)) =
            (table.post_task, table.watch_fd, table.unwatch_fd)
        else {
            anyhow::bail!(
                "this engine (API version {}) can't run the app's tasks on its loop: it has no postTask, watchFd or unwatchFd",
                table.version
            );
        };
        check_display(table)?;
        Ok(Rc::new(Self {
            post_task,
            watch_fd,
            unwatch_fd,
            stopped: Cell::new(false),
        }))
    }

    pub fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        let (watches, tasks) = REGISTRY.with_borrow_mut(|registry| {
            (
                std::mem::take(&mut registry.watches),
                std::mem::take(&mut registry.tasks),
            )
        });
        for watch in watches.values() {
            unsafe { (self.unwatch_fd)(watch.engine_watch) };
        }
        drop(watches);
        drop(tasks);
    }
}

impl HostLoop for TableLoop {
    fn watch_fd(
        &self,
        fd: RawFd,
        interest: FdInterest,
        callback: Box<dyn FnMut()>,
    ) -> anyhow::Result<HostWatch> {
        anyhow::ensure!(!self.stopped.get(), "the engine is stopping");
        let id = REGISTRY.with_borrow_mut(|registry| {
            let id = registry.mint();
            registry.watches.insert(
                id,
                Watch {
                    engine_watch: 0,
                    ready: Some(callback),
                },
            );
            id
        });
        let engine_watch =
            unsafe { (self.watch_fd)(fd, interest_bits(interest), fd_ready, context(id)) };
        if engine_watch == 0 {
            let refused = REGISTRY.with_borrow_mut(|registry| registry.watches.remove(&id));
            drop(refused);
            anyhow::bail!("the engine wouldn't watch fd {fd}");
        }
        REGISTRY.with_borrow_mut(|registry| {
            if let Some(watch) = registry.watches.get_mut(&id) {
                watch.engine_watch = engine_watch;
            }
        });
        Ok(HostWatch(id))
    }

    fn unwatch(&self, watch: HostWatch) {
        let removed = REGISTRY.with_borrow_mut(|registry| registry.watches.remove(&watch.0));
        if let Some(removed) = removed {
            if !self.stopped.get() && removed.engine_watch != 0 {
                unsafe { (self.unwatch_fd)(removed.engine_watch) };
            }
            drop(removed);
        }
    }

    fn post_task(&self, delay: Duration, task: Box<dyn FnOnce()>) {
        if self.stopped.get() {
            drop(task);
            return;
        }
        let id = REGISTRY.with_borrow_mut(|registry| {
            let id = registry.mint();
            registry.tasks.insert(id, task);
            id
        });
        let micros = u64::try_from(delay.as_micros()).unwrap_or(u64::MAX);
        let status = unsafe { (self.post_task)(micros, run_task, context(id)) };
        if status != ARDIA_ENGINE_OK {
            let refused = REGISTRY.with_borrow_mut(|registry| registry.tasks.remove(&id));
            drop(refused);
        }
    }

    fn request_quit(&self) {
        ardia_app::hosted_desktop::request_quit();
    }
}
