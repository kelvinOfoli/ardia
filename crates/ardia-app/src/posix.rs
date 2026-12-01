pub fn clear_errno() {
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error() = 0;
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        *libc::__errno_location() = 0;
    }
}

pub fn random_u32() -> u32 {
    #[cfg(target_os = "macos")]
    {
        unsafe { libc::arc4random() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        uuid::Uuid::new_v4().as_u64_pair().0 as u32
    }
}
