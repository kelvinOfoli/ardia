use std::time::Duration;

use gpui::{App, Window};

pub const HIDDEN_FRAME_EVERY: Duration = Duration::from_millis(250);

#[cfg(target_os = "macos")]
pub fn request_frame(window: &mut Window) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let view = appkit.ns_view.as_ptr().cast::<AnyObject>();
    unsafe {
        let layer: *mut AnyObject = msg_send![view, layer];
        if let Some(layer) = layer.as_ref() {
            let _: () = msg_send![layer, setNeedsDisplay];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn request_frame(window: &mut Window) {
    let _ = window;
}

pub fn nudges_hidden_windows(background: bool) -> bool {
    nudges_hidden_windows_when(background, gpui::frame_tap::films_hidden_windows())
}

fn nudges_hidden_windows_when(background: bool, filmed: bool) -> bool {
    background && !filmed
}

pub fn keep_drawing(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(HIDDEN_FRAME_EVERY).await;
            cx.update(|cx| {
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, _| {
                        if window.wants_frame() {
                            request_frame(window);
                        }
                    });
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_windows_are_nudged_unless_the_frame_tap_films_them() {
        assert!(nudges_hidden_windows_when(true, false));
        assert!(!nudges_hidden_windows_when(true, true));
        assert!(!nudges_hidden_windows_when(false, false));
        assert!(!nudges_hidden_windows_when(false, true));
    }

    #[test]
    fn without_the_frame_tap_hidden_windows_are_nudged_as_before() {
        if std::env::var_os(gpui::frame_tap::FRAME_TAP_ENV).is_none() {
            assert!(nudges_hidden_windows(true));
            assert!(!nudges_hidden_windows(false));
        }
    }
}
