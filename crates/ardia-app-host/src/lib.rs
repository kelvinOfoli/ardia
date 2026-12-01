#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use ardia_engine::engine_api::{
    ARDIA_APP_ABI_VERSION, ARDIA_APP_START_OK, ArdiaAppAbiVersionFn, ArdiaAppStartFailureTextFn,
    ArdiaAppStartFn, ArdiaAppStopFn, ArdiaEngineApi,
};

#[cfg(target_os = "linux")]
mod host_loop;

pub const START_REFUSED: i32 = 1;
pub const START_PANICKED: i32 = 2;
pub const START_AGAIN: i32 = 3;

static STARTED: AtomicBool = AtomicBool::new(false);
static FAILURE: Mutex<Option<&'static CStr>> = Mutex::new(None);
#[cfg(windows)]
static FAILURE_WIDE: Mutex<Option<&'static [u16]>> = Mutex::new(None);

#[cfg(any(target_os = "linux", target_os = "windows"))]
type Engine = ardia_engine::desktop::DesktopEngine<ardia_engine::desktop::ApiTransport>;

#[cfg(any(target_os = "linux", target_os = "windows"))]
struct Running {
    engine: std::sync::Arc<Engine>,
    #[cfg(target_os = "linux")]
    host: std::rc::Rc<host_loop::TableLoop>,
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
struct Running;

thread_local! {
    static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
}

const _: ArdiaAppAbiVersionFn = ArdiaAppAbiVersion;
const _: ArdiaAppStartFn = ArdiaAppStart;
const _: ArdiaAppStopFn = ArdiaAppStop;
const _: ArdiaAppStartFailureTextFn = ArdiaAppStartFailureText;
#[cfg(windows)]
const _: ardia_engine::engine_api::ArdiaAppPreTranslateMessageFn = ArdiaAppPreTranslateMessage;

fn remember_failure(text: &str) {
    let clean: String = text.chars().filter(|c| *c != '\0').collect();
    log::error!("the app refused to start: {clean}");
    #[cfg(windows)]
    {
        let wide: Vec<u16> = clean.encode_utf16().chain(std::iter::once(0)).collect();
        let wide: &'static [u16] = Box::leak(wide.into_boxed_slice());
        if let Ok(mut slot) = FAILURE_WIDE.lock() {
            *slot = Some(wide);
        }
    }
    let narrow: &'static CStr =
        Box::leak(CString::new(clean).unwrap_or_default().into_boxed_c_str());
    if let Ok(mut slot) = FAILURE.lock() {
        *slot = Some(narrow);
    }
}

fn refuse(code: i32, text: &str) -> i32 {
    remember_failure(text);
    code
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppAbiVersion() -> u32 {
    ARDIA_APP_ABI_VERSION
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppStart(engine: *const ArdiaEngineApi) -> i32 {
    if STARTED.swap(true, Ordering::AcqRel) {
        return refuse(START_AGAIN, "the app was already started in this process");
    }
    let started = catch_unwind(AssertUnwindSafe(|| unsafe { start(engine) }));
    let code = match started {
        Ok(Ok(())) => return ARDIA_APP_START_OK,
        Ok(Err(problem)) => refuse(START_REFUSED, &format!("{problem:#}")),
        Err(_) => refuse(START_PANICKED, "the app panicked while it started"),
    };
    if catch_unwind(tear_down).is_err() {
        log::error!("the app panicked while undoing a refused start");
    }
    code
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppStop() {
    if catch_unwind(tear_down).is_err() {
        log::error!("the app panicked while it stopped");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppStartFailureText() -> *const c_char {
    let failure = catch_unwind(|| FAILURE.lock().ok().and_then(|slot| *slot))
        .ok()
        .flatten();
    failure.map_or(c"".as_ptr(), CStr::as_ptr)
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppStartFailure() -> *const u16 {
    const EMPTY: [u16; 1] = [0];
    let failure = catch_unwind(|| FAILURE_WIDE.lock().ok().and_then(|slot| *slot))
        .ok()
        .flatten();
    failure.map_or(EMPTY.as_ptr(), <[u16]>::as_ptr)
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArdiaAppPreTranslateMessage(message: *const std::ffi::c_void) -> i32 {
    if message.is_null() {
        return 0;
    }
    let message = unsafe { &*message.cast::<gpui_platform::WindowsMessage>() };
    catch_unwind(AssertUnwindSafe(|| {
        gpui_platform::windows_pre_translate_message(message)
    }))
    .map_or(0, i32::from)
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[allow(clippy::arc_with_non_send_sync)]
unsafe fn start(api: *const ArdiaEngineApi) -> anyhow::Result<()> {
    ardia_app::logging::init();
    let table = unsafe { ArdiaEngineApi::read(api) }?;
    let config = ardia_app::hosted_desktop::launch_config(std::env::args_os());
    #[cfg(target_os = "linux")]
    let (app, host) = {
        let host = host_loop::TableLoop::from_table(&table)?;
        let app = gpui_platform::attached_linux_application(host.clone())?;
        (app, host)
    };
    #[cfg(target_os = "windows")]
    let app = {
        let _ = table;
        gpui_platform::attached_windows_application(ardia_app::hosted_desktop::request_quit)?
    };
    #[cfg(target_os = "linux")]
    let engine = std::sync::Arc::new(unsafe { ardia_engine::linux::from_api(api) }?);
    #[cfg(target_os = "windows")]
    let engine = std::sync::Arc::new(unsafe { ardia_engine::windows::from_api(api) }?);
    RUNNING.with_borrow_mut(|slot| {
        *slot = Some(Running {
            engine: engine.clone(),
            #[cfg(target_os = "linux")]
            host,
        })
    });
    if config.scratch
        && let Some(engine_dir) = engine.host_user_data_dir()
    {
        anyhow::ensure!(
            ardia_app::cli::same_folder(
                std::path::Path::new(&engine_dir),
                &config.chromium_data_dir()
            ),
            "the engine keeps its profile in {engine_dir} but the app's data folder is {}; start both on the same folder",
            config.data_dir.display()
        );
    }
    ardia_app::hosted_desktop::start(engine, app, config)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
unsafe fn start(api: *const ArdiaEngineApi) -> anyhow::Result<()> {
    let _ = api;
    anyhow::bail!(
        "the app library runs inside the Linux and Windows engines; macOS starts from the ardia binary"
    )
}

fn tear_down() {
    if catch_unwind(ardia_app::hosted_desktop::stop).is_err() {
        log::error!("the app panicked while letting go of its windows and writers");
    }
    let running = RUNNING.with(|slot| slot.try_borrow_mut().ok().and_then(|mut slot| slot.take()));
    if let Some(running) = running {
        release(running);
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn release(running: Running) {
    running.engine.stop();
    let cancelled =
        ardia_engine::abi::cancel_host_replies() + ardia_engine::abi::cancel_service_replies();
    if cancelled > 0 {
        log::info!("{cancelled} engine calls were still waiting when the app stopped");
    }
    #[cfg(target_os = "linux")]
    running.host.stop();
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn release(_: Running) {}
