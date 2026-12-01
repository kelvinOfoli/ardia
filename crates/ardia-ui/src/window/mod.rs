pub mod backdrop;
pub mod browser_window;
pub mod chrome;
pub mod command_home;
pub mod commands;
pub mod forget;
pub mod frozen_page;
pub mod full_screen_restore;
pub mod hover_hold;
pub mod layout;
pub mod motion;
pub mod native_views;
pub mod new_tab_linger;
pub mod page_full_screen;
pub mod page_overlays;
pub mod panes;
pub mod parts;
pub mod peek_stage;
pub mod profile_pager;
pub mod retiring_page;
pub mod sidebar_peek;
pub mod swipe_overlay;
pub mod swipe_tracker;
pub mod switch_hold;

use std::collections::HashMap;

use ardia_state::WindowId;
use ardia_state::model::Frame;
use gpui::{
    App, Bounds, ExternalWindowHandle, Global, Pixels, Point, Size, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};

use crate::window::browser_window::BrowserWindowView;

pub const DEFAULT_SIZE: [f32; 2] = [1280.0, 820.0];
pub const MIN_HEIGHT: f32 = 400.0;

#[derive(Default)]
pub struct WindowRegistry {
    browsers: HashMap<WindowId, WindowHandle<BrowserWindowView>>,
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    pub fn insert(window: WindowId, handle: WindowHandle<BrowserWindowView>, cx: &mut App) {
        cx.default_global::<WindowRegistry>()
            .browsers
            .insert(window, handle);
    }

    pub fn remove(window: &WindowId, cx: &mut App) {
        if let Some(registry) = cx.try_global::<WindowRegistry>()
            && registry.browsers.contains_key(window)
        {
            cx.global_mut::<WindowRegistry>().browsers.remove(window);
        }
    }

    pub fn get(window: &WindowId, cx: &App) -> Option<WindowHandle<BrowserWindowView>> {
        cx.try_global::<WindowRegistry>()
            .and_then(|registry| registry.browsers.get(window).copied())
    }
}

pub fn frame_bounds(frame: Option<&Frame>, fallback: [f32; 2], cx: &App) -> Bounds<Pixels> {
    match frame.filter(|frame| frame.is_valid()) {
        Some(frame) => Bounds {
            origin: point(px(frame.x as f32), px(frame.y as f32)),
            size: size(px(frame.width as f32), px(frame.height as f32)),
        },
        None => Bounds::centered(None, size(px(fallback[0]), px(fallback[1])), cx),
    }
}

pub struct WindowSpec {
    pub bounds: Bounds<Pixels>,
    pub title: &'static str,
    pub lights: Point<Pixels>,
    pub min: Size<Pixels>,
    pub background: bool,
    pub host_window: Option<ExternalWindowHandle>,
    pub resizable: bool,
    pub deep_color: bool,
}

pub const BACKGROUND_ENV: &str = "ARDIA_BACKGROUND";

pub fn hidden_instance(value: Option<&str>) -> bool {
    value == Some("1")
}

pub fn keeps_key_look() -> bool {
    hidden_instance(std::env::var(BACKGROUND_ENV).ok().as_deref())
}

pub fn looks_active(window: &gpui::Window) -> bool {
    window.is_window_active() || keeps_key_look()
}

pub fn window_options(spec: WindowSpec) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(spec.bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(spec.title.into()),
            appears_transparent: true,
            traffic_light_position: Some(spec.lights),
        }),
        window_background: WindowBackgroundAppearance::LiquidGlass,
        focus: !spec.background,
        show: true,
        is_resizable: spec.resizable,
        window_min_size: Some(spec.min),
        use_display_p3: false,
        deep_color: spec.deep_color,
        keeps_key_appearance: keeps_key_look(),
        app_id: Some("dev.ardia.browser".into()),
        host_window: spec.host_window,
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    #[cfg(target_os = "macos")]
    fn browser_windows_draw_in_deep_color_and_settings_windows_do_not(
        cx: &mut gpui::TestAppContext,
    ) {
        let browser = crate::tests::support::Browser::open(cx);
        let mut visual = gpui::VisualTestContext::from_window(browser.handle.into(), cx);
        assert!(visual.window_deep_color(), "a browser window");
        let little = browser
            .host
            .open_window(ardia_state::windows::WindowKind::LittleArdia, None)
            .expect("a Little Ardia window");
        let shared: std::sync::Arc<dyn crate::UiHost> = browser.host;
        let little = cx
            .update(|cx| {
                crate::open_little_ardia_window(
                    shared.clone(),
                    crate::OpenWindowTarget {
                        window_id: little,
                        ..crate::OpenWindowTarget::default()
                    },
                    cx,
                )
            })
            .expect("Little Ardia opens");
        let mut visual = gpui::VisualTestContext::from_window(little, cx);
        assert!(visual.window_deep_color(), "a Little Ardia window");
        let settings = cx
            .update(|cx| crate::open_settings_window(shared, cx))
            .expect("settings open");
        let mut visual = gpui::VisualTestContext::from_window(settings, cx);
        assert!(!visual.window_deep_color(), "the settings window");
    }

    #[test]
    fn only_hidden_instances_keep_the_key_look() {
        assert!(hidden_instance(Some("1")));
        assert!(!hidden_instance(Some("0")));
        assert!(!hidden_instance(None));
    }
}
