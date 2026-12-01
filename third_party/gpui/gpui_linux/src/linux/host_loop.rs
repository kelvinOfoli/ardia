use std::{os::fd::RawFd, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FdInterest {
    pub readable: bool,
    pub writable: bool,
}

impl FdInterest {
    pub const READABLE: Self = Self {
        readable: true,
        writable: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostWatch(pub u64);

pub trait HostLoop {
    fn watch_fd(
        &self,
        fd: RawFd,
        interest: FdInterest,
        callback: Box<dyn FnMut()>,
    ) -> anyhow::Result<HostWatch>;

    fn unwatch(&self, watch: HostWatch);

    fn post_task(&self, delay: Duration, task: Box<dyn FnOnce()>);

    fn request_quit(&self);
}

pub const ATTACHED_NEEDS_X11: &str =
    "attached mode needs X11 until #5077 L5: set DISPLAY (XWayland works)";
