use std::sync::Arc;

use ardia_state::shortcuts::Modifiers;
use ardia_ui::host_data::HostTopics;

use crate::coordinator::AppCoordinator;

pub fn install(coordinator: &Arc<AppCoordinator>) {
    let weak = Arc::downgrade(coordinator);
    observe(move || {
        if let Some(coordinator) = weak.upgrade() {
            coordinator.signal.emit(HostTopics::MENU_CLOSED);
        }
    });
}

/// Whether any modifier the Tab Switcher is held by (`hold`) is down now.
#[cfg(target_os = "macos")]
pub fn switcher_keys_held(hold: Modifiers) -> bool {
    use ardia_state::ctrl_tab_keys::hold_is_down;
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};
    let flags = NSEvent::modifierFlags_class();
    hold_is_down(
        hold,
        Modifiers {
            control: flags.contains(NSEventModifierFlags::Control),
            option: flags.contains(NSEventModifierFlags::Option),
            shift: flags.contains(NSEventModifierFlags::Shift),
            command: flags.contains(NSEventModifierFlags::Command),
            function: false,
        },
    )
}

#[cfg(not(target_os = "macos"))]
pub fn switcher_keys_held(_hold: Modifiers) -> bool {
    true
}

#[cfg(target_os = "macos")]
fn observe(closed: impl Fn() + 'static) {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    unsafe {
        let center: Option<Retained<AnyObject>> =
            msg_send![class!(NSNotificationCenter), defaultCenter];
        let queue: Option<Retained<AnyObject>> = msg_send![class!(NSOperationQueue), mainQueue];
        let (Some(center), Some(queue)) = (center, queue) else {
            return;
        };
        let block = RcBlock::new(move |_: NonNull<AnyObject>| closed());
        let name = NSString::from_str("NSMenuDidEndTrackingNotification");
        let nothing: *const AnyObject = std::ptr::null();
        let observer: Option<Retained<AnyObject>> = msg_send![
            &*center,
            addObserverForName: &*name,
            object: nothing,
            queue: &*queue,
            usingBlock: &*block
        ];
        std::mem::forget(observer);
        std::mem::forget(block);
    }
}

#[cfg(not(target_os = "macos"))]
fn observe(_closed: impl Fn() + 'static) {}
