use std::future::Future;
use std::time::Duration;

use ardia_telemetry::Consent;
use ardia_telemetry::counts::{
    CountingScope, consent_in_scope, counting_in, counting_scope, counting_under,
};
use futures::channel::oneshot;

use crate::coordinator::AppCoordinator;

pub(crate) type Token = Option<Consent>;

pub(crate) fn token() -> Token {
    consent_in_scope()
}

pub(crate) fn current_period() -> Token {
    ardia_telemetry::consent_now()
}

pub(crate) fn stamp() -> Option<std::sync::Arc<str>> {
    token().map(|consent| std::sync::Arc::from(consent.epoch()))
}

pub(crate) fn token_of(stamp: Option<&str>) -> Token {
    stamp.and_then(ardia_telemetry::Consent::from_epoch)
}

pub(crate) fn carry_consent_with_updates(store: &ardia_state::BrowserStore) {
    store.carry_with_each_update(stamp, |stamp, run| {
        counting_under(token_of(stamp.as_deref()), run)
    });
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Carried(Token);

pub(crate) fn carried() -> Carried {
    Carried(token())
}

impl Carried {
    pub(crate) fn enter(&self) -> CountingScope {
        counting_scope(self.0.clone())
    }
}

#[derive(Debug)]
pub(crate) struct Counted<T> {
    item: T,
    carried: Carried,
}

impl<T> Counted<T> {
    pub(crate) fn new(item: T) -> Self {
        Self {
            item,
            carried: carried(),
        }
    }

    pub(crate) fn under(token: Token, item: T) -> Self {
        Self {
            item,
            carried: Carried(token),
        }
    }

    pub(crate) fn get(&self) -> &T {
        &self.item
    }

    pub(crate) fn enter(&self) -> CountingScope {
        self.carried.enter()
    }

    pub(crate) fn into_inner(self) -> T {
        self.item
    }

    pub(crate) fn run<R>(self, job: impl FnOnce(T) -> R) -> R {
        let _counting = self.carried.enter();
        job(self.item)
    }
}

pub(crate) fn thread_under(
    name: &str,
    token: Token,
    job: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || counting_under(token, job))
        .map(|_| ())
}

pub(crate) fn sleep_under(name: &str, delay: Duration) -> oneshot::Receiver<()> {
    let (done, wait) = oneshot::channel();
    let started = thread_under(name, token(), move || {
        std::thread::sleep(delay);
        let _ = done.send(());
    });
    if let Err(problem) = started {
        log::debug!("a {name} timer didn't start: {problem}");
    }
    wait
}

impl AppCoordinator {
    pub(crate) fn spawn_under(&self, token: Token, task: impl Future<Output = ()> + 'static) {
        let ticket = crate::request_ticket::current();
        self.spawn_uncounted(counting_in(
            token,
            crate::request_ticket::carried(ticket, task),
        ));
    }

    pub(crate) fn post_under(
        &self,
        token: Token,
        job: impl FnOnce(&AppCoordinator) + Send + 'static,
    ) {
        self.post_uncounted(move |c| counting_under(token, || job(c)));
    }

    pub(crate) fn later_under(
        &self,
        name: &str,
        token: Token,
        delay: Duration,
        job: impl FnOnce(&AppCoordinator) + Send + 'static,
    ) -> bool {
        self.later_or_else_under(name, token, delay, job, || {})
    }

    pub(crate) fn later_or_else_under(
        &self,
        name: &str,
        token: Token,
        delay: Duration,
        job: impl FnOnce(&AppCoordinator) + Send + 'static,
        gone: impl FnOnce() + Send + 'static,
    ) -> bool {
        let me = self.weak();
        let posted = token.clone();
        let started = thread_under(name, token, move || {
            std::thread::sleep(delay);
            match me.upgrade() {
                Some(coordinator) => coordinator.post_under(posted, job),
                None => gone(),
            }
        });
        if let Err(problem) = &started {
            log::debug!("a {name} timer didn't start: {problem}");
        }
        started.is_ok()
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod main_queue {
    use std::time::Duration;

    use ardia_telemetry::counts::counting_under;

    use super::Token;

    type Later = Box<dyn FnOnce() + Send>;

    #[repr(C)]
    struct DispatchQueue {
        _opaque: [u8; 0],
    }

    unsafe extern "C" {
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_after_f(
            when: u64,
            queue: *const DispatchQueue,
            context: *mut std::ffi::c_void,
            work: extern "C" fn(*mut std::ffi::c_void),
        );
        fn dispatch_time(when: u64, delta: i64) -> u64;
    }

    extern "C" fn run_later(context: *mut std::ffi::c_void) {
        let job = unsafe { Box::from_raw(context.cast::<Later>()) };
        job();
    }

    pub(crate) fn later_under(token: Token, delay: Duration, job: impl FnOnce() + Send + 'static) {
        let boxed: Box<Later> = Box::new(Box::new(move || counting_under(token, job)));
        unsafe {
            dispatch_after_f(
                dispatch_time(0, delay.as_nanos() as i64),
                &raw const _dispatch_main_q,
                Box::into_raw(boxed).cast(),
                run_later,
            );
        }
    }
}

#[cfg(test)]
mod guard;
