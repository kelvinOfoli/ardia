use ardia_engine::TabAction;
use ardia_state::commands::Command;
use ardia_state::windows::WindowKind;
use ardia_state::{TabId, WindowId};
use ardia_ui::window::command_home::{CommandHome, home};
use ardia_ui::{DevToolsPanel, UtilityWindowKind};

use crate::coordinator::{AppCoordinator, ShellEffect};
use crate::menu_bridge::{CommandOutcome, focused_window};

pub const IDC_DEV_TOOLS_CONSOLE: i32 = 40005;
pub const IDC_DEV_TOOLS_INSPECT: i32 = 40023;
pub const NO_FREEZE_RECORDS: &str = "Freeze records aren't kept on this platform.";
pub const REPOSITORY: &str = "https://github.com/ardia-browser/ardia";
pub const ABOUT_NOTICE: &str = "© 2026 Mantra Patel. Ardia is free software under the GNU General Public License v3, with ABSOLUTELY NO WARRANTY. Its source is at the link below. It's built on Chromium and uBlock Origin, each under its own license.";

pub const JUMP_TO_SELECTION_SCRIPT: &str = r#"(() => {
  const focused = () => {
    let el = document.activeElement;
    for (;;) {
      if (el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement;
      else if (el && el.tagName === "IFRAME") {
        try { el = el.contentDocument.activeElement; } catch (e) { return el; }
      } else return el;
    }
  };
  const isTextField = (el) => !!el && !el.readOnly && !el.disabled &&
    (el.tagName === "TEXTAREA" || (el.tagName === "INPUT" && /^(text|search|url|email|tel|)$/i.test(el.getAttribute("type") || "")));
  const el = focused();
  if (isTextField(el)) {
    const [start, end] = [el.selectionStart, el.selectionEnd];
    el.scrollIntoView({ block: "center", inline: "nearest" });
    el.setSelectionRange(end, end);
    el.setSelectionRange(start, end);
    if (el.tagName === "TEXTAREA") {
      const style = getComputedStyle(el);
      const lineHeight = parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.2;
      const line = el.value.slice(0, start).split("\n").length - 1;
      el.scrollTop = Math.max(0, line * lineHeight - el.clientHeight / 2);
    }
    return post("result", "true");
  }
  const win = el ? el.ownerDocument.defaultView : window;
  const sel = win.getSelection();
  if (!sel || !sel.rangeCount || (sel.isCollapsed && !(el && el.isContentEditable))) return post("result", "false");
  const range = sel.getRangeAt(0);
  const node = range.startContainer.nodeType === 1 ? range.startContainer : range.startContainer.parentElement;
  node.scrollIntoView({ block: "center", inline: "nearest" });
  const r = range.getBoundingClientRect();
  if (r.height && (r.top < 0 || r.bottom > win.innerHeight)) win.scrollBy(0, r.top + r.height / 2 - win.innerHeight / 2);
  post("result", "true");
})()"#;

pub fn display_version(version: &str) -> String {
    match version.rsplit_once("-nightly.") {
        Some((base, number))
            if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) =>
        {
            format!("{base} Nightly {number}")
        }
        _ => version.to_owned(),
    }
}

pub fn about_links(version: &str) -> [(&'static str, String); 3] {
    [
        ("Source code", format!("{REPOSITORY}/tree/v{version}")),
        ("License", format!("{REPOSITORY}/blob/v{version}/LICENSE")),
        ("Credits", format!("{REPOSITORY}/blob/v{version}/NOTICE")),
    ]
}

pub const VIDEO_TOUR_KEY: &str = "ACVideoTourURL";

pub fn video_tour_url_of(raw: Option<&str>) -> Option<String> {
    let url = raw?.trim();
    let lower = url.to_ascii_lowercase();
    let scheme_ends = lower.find("://")?;
    (lower[..scheme_ends].starts_with("http") && url.len() > scheme_ends + 3)
        .then(|| url.to_owned())
}

pub fn video_tour_url() -> Option<String> {
    static URL: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    URL.get_or_init(|| video_tour_url_of(info_string(VIDEO_TOUR_KEY).as_deref()))
        .clone()
}

#[cfg(target_os = "macos")]
fn info_string(key: &str) -> Option<String> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let bundle: Option<Retained<AnyObject>> = unsafe { msg_send![class!(NSBundle), mainBundle] };
    let bundle = bundle?;
    let key = NSString::from_str(key);
    let value: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*bundle, objectForInfoDictionaryKey: &*key] };
    let value = value?;
    let is_string: bool = unsafe { msg_send![&*value, isKindOfClass: class!(NSString)] };
    if !is_string {
        return None;
    }
    let text: Retained<NSString> = unsafe { Retained::cast_unchecked(value) };
    Some(text.to_string())
}

#[cfg(not(target_os = "macos"))]
fn info_string(_key: &str) -> Option<String> {
    None
}

pub fn release_notes_url(page: &str, version: &str) -> Option<String> {
    let lower = page.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    Some(if version.is_empty() {
        page.to_owned()
    } else {
        format!("{page}#{version}")
    })
}

fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn email_page_link(title: Option<&str>, url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https:") || lower.starts_with("http:")) {
        return None;
    }
    let clean = ardia_state::omnibox::url::clean_url(url);
    let subject = crate::context_menu_share::clean_link_title(title, url)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| clean.clone());
    Some(format!(
        "mailto:?subject={}&body={}",
        encode_component(&subject),
        encode_component(&clean)
    ))
}

pub fn chrome_command_for_panel(panel: DevToolsPanel) -> i32 {
    match panel {
        DevToolsPanel::Console => IDC_DEV_TOOLS_CONSOLE,
        DevToolsPanel::Inspect => IDC_DEV_TOOLS_INSPECT,
    }
}

fn joined(command: &str, arg: Option<&str>) -> String {
    match arg {
        Some(arg) => format!("{command}:{arg}"),
        None => command.to_owned(),
    }
}

impl AppCoordinator {
    pub fn run_menu_command(
        &self,
        command: &str,
        arg: Option<&str>,
    ) -> Result<CommandOutcome, String> {
        if command == Command::FindInPage.id()
            && arg.is_none()
            && self.key_utility() == Some(UtilityWindowKind::Settings)
        {
            ardia_telemetry::counts::count("menu_find_in_settings");
            self.effect(ShellEffect::UtilityCommand {
                kind: UtilityWindowKind::Settings,
                command: command.to_owned(),
            });
            return Ok(CommandOutcome::Ran);
        }
        match self.window_for_menu(&joined(command, arg)) {
            Some(window) => {
                ardia_telemetry::counts::count("menu_commands_run_in_window");
                self.for_ui(Some(window), command, arg)
            }
            None => self.run_command(command, arg),
        }
    }

    fn window_for_menu(&self, id: &str) -> Option<WindowId> {
        let (command, _) = Command::parse_id(id)?;
        if home(command) != CommandHome::Window {
            return None;
        }
        let state = self.store().snapshot();
        let window = focused_window(&state)?;
        let kind = state.window(window.as_str())?.kind;
        (matches!(kind, WindowKind::Main | WindowKind::Incognito)
            && self.gpui_window(&window).is_some())
        .then_some(window)
    }

    pub fn show_devtools_for(&self, tab: &TabId, panel: DevToolsPanel) -> Result<(), String> {
        let (Some(engine), Some(engine_tab)) = (self.engine(), self.engine_tab(tab)) else {
            return Err("the page isn't open in the engine".into());
        };
        ardia_telemetry::counts::count(match panel {
            DevToolsPanel::Console => "devtools_console_opens",
            DevToolsPanel::Inspect => "devtools_inspect_opens",
        });
        let ran = engine
            .tab_action(
                engine_tab,
                TabAction::ExecuteChromeCommand {
                    command: chrome_command_for_panel(panel),
                },
            )
            .unwrap_or(false);
        if ran {
            return Ok(());
        }
        let name = match panel {
            DevToolsPanel::Console => "console",
            DevToolsPanel::Inspect => "elements",
        };
        engine
            .show_devtools_panel(engine_tab, name)
            .map_err(|e| e.to_string())
    }

    pub fn jump_to_selection_in(&self, tab: &TabId) {
        let ran = self.evaluate_page(tab, JUMP_TO_SELECTION_SCRIPT);
        self.spawn(async move {
            if ran.await.is_none() {
                log::debug!("jump to selection got no answer from the page");
            }
        });
    }

    pub(crate) fn email_page_location(&self, tab: &TabId) -> Result<CommandOutcome, String> {
        let state = self.store().snapshot();
        let page = state.tab(tab.as_str()).ok_or("there's no tab")?;
        let title = page
            .custom_title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&page.title);
        let Some(link) = email_page_link(Some(title), &page.url) else {
            return Ok(CommandOutcome::Ran);
        };
        ardia_telemetry::counts::count("page_links_emailed");
        open_external(&link, self.config().background);
        Ok(CommandOutcome::Ran)
    }

    pub(crate) fn open_release_notes(
        &self,
        window: Option<WindowId>,
    ) -> Result<CommandOutcome, String> {
        let url = release_notes_url(
            crate::menu_bridge::RELEASE_NOTES_URL,
            crate::cli::APP_VERSION,
        )
        .ok_or("release notes aren't set for this build")?;
        ardia_telemetry::counts::count("release_notes_opens_from_menu");
        self.open_in_tab_of(window, &url)?;
        Ok(CommandOutcome::Ran)
    }

    pub(crate) fn open_video_tour(
        &self,
        window: Option<WindowId>,
    ) -> Result<CommandOutcome, String> {
        let url = video_tour_url().ok_or("there's no video tour for this build")?;
        self.open_in_tab_of(window, &url)?;
        Ok(CommandOutcome::Ran)
    }

    pub(crate) fn toggle_keep_on_top(
        &self,
        window: Option<WindowId>,
    ) -> Result<CommandOutcome, String> {
        let window = window.ok_or("there's no window to keep on top")?;
        ardia_telemetry::counts::count("keep_on_top_toggles");
        self.effect(ShellEffect::ToggleKeepOnTop { window });
        Ok(CommandOutcome::Ran)
    }

    pub(crate) fn arrange_windows(&self, effect: ShellEffect) -> Result<CommandOutcome, String> {
        ardia_telemetry::counts::count(match effect {
            ShellEffect::MinimizeAll => "windows_minimized_all",
            _ => "windows_arranged_in_front",
        });
        self.effect(effect);
        Ok(CommandOutcome::Ran)
    }

    pub(crate) fn show_about(&self) -> Result<CommandOutcome, String> {
        ardia_telemetry::counts::count("about_panel_opens");
        self.effect(ShellEffect::ShowAbout);
        Ok(CommandOutcome::Ran)
    }
}

#[cfg(target_os = "macos")]
fn open_external(url: &str, background: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSString, NSURL};
    if background {
        log::info!("an external link wasn't opened in background mode");
        return;
    }
    let Some(target) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return;
    };
    unsafe {
        let workspace: *mut AnyObject = msg_send![objc2::class!(NSWorkspace), sharedWorkspace];
        let _: bool = msg_send![workspace, openURL: &*target];
    }
}

#[cfg(not(target_os = "macos"))]
fn open_external(url: &str, background: bool) {
    let _ = (url, background);
    log::info!("external links open only on macOS here");
}

pub fn arrange_in_front(cx: &mut gpui::App) {
    #[cfg(target_os = "macos")]
    unsafe {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![app, arrangeInFront: none];
        let _ = cx;
    }
    #[cfg(not(target_os = "macos"))]
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
}

pub fn show_about_panel(background: bool) {
    #[cfg(target_os = "macos")]
    if !background {
        native::show_about();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = background;
}

#[cfg(target_os = "macos")]
pub mod native {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    pub const NORMAL_LEVEL: isize = 0;
    pub const FLOATING_LEVEL: isize = 3;

    fn ns_window_of(window: &mut gpui::Window) -> Option<Retained<AnyObject>> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let view = appkit.ns_view.as_ptr().cast::<AnyObject>();
        unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            Retained::retain(ns_window)
        }
    }

    pub fn kept_on_top(window: &mut gpui::Window) -> bool {
        ns_window_of(window).is_some_and(|ns| {
            let level: isize = unsafe { msg_send![&*ns, level] };
            level == FLOATING_LEVEL
        })
    }

    pub fn toggle_keep_on_top(window: &mut gpui::Window) -> Option<bool> {
        let ns = ns_window_of(window)?;
        let level: isize = unsafe { msg_send![&*ns, level] };
        let on = level != FLOATING_LEVEL;
        let next = if on { FLOATING_LEVEL } else { NORMAL_LEVEL };
        let _: () = unsafe { msg_send![&*ns, setLevel: next] };
        Some(on)
    }

    pub fn check_command(bar: &mut ardia_engine::macos::menu::MenuBar, id: &str, on: bool) {
        use ardia_engine::macos::menu::MenuItem;
        fn walk(items: &mut [MenuItem], id: &str, on: bool) {
            for item in items {
                match item {
                    MenuItem::Command(command) if command.command == id => command.checked = on,
                    MenuItem::Submenu(menu) => walk(&mut menu.items, id, on),
                    _ => {}
                }
            }
        }
        for menu in &mut bar.menus {
            walk(&mut menu.items, id, on);
        }
    }

    fn ns(text: &str) -> Retained<NSString> {
        NSString::from_str(text)
    }

    pub fn show_about() {
        let version = crate::cli::APP_VERSION;
        unsafe {
            let small: f64 = msg_send![objc2::class!(NSFont), smallSystemFontSize];
            let font: *mut AnyObject = msg_send![objc2::class!(NSFont), systemFontOfSize: small];
            let color: *mut AnyObject = msg_send![objc2::class!(NSColor), secondaryLabelColor];
            let centered: *mut AnyObject = msg_send![objc2::class!(NSMutableParagraphStyle), new];
            let _: () = msg_send![centered, setAlignment: 2isize];
            let plain: *mut AnyObject = msg_send![objc2::class!(NSMutableDictionary), new];
            let _: () = msg_send![plain, setObject: font, forKey: &*ns("NSFont")];
            let _: () = msg_send![plain, setObject: color, forKey: &*ns("NSColor")];
            let _: () = msg_send![plain, setObject: centered, forKey: &*ns("NSParagraphStyle")];
            let credits: *mut AnyObject =
                msg_send![objc2::class!(NSMutableAttributedString), alloc];
            let opening = ns(&format!("{}\n\n", super::ABOUT_NOTICE));
            let credits: *mut AnyObject =
                msg_send![credits, initWithString: &*opening, attributes: plain];
            let append = |text: &str, attributes: *mut AnyObject| {
                let part: *mut AnyObject = msg_send![objc2::class!(NSAttributedString), alloc];
                let part: *mut AnyObject =
                    msg_send![part, initWithString: &*ns(text), attributes: attributes];
                let _: () = msg_send![credits, appendAttributedString: part];
            };
            for (index, (title, url)) in super::about_links(version).iter().enumerate() {
                if index > 0 {
                    append("  ·  ", plain);
                }
                let linked: *mut AnyObject = msg_send![plain, mutableCopy];
                let _: () = msg_send![linked, setObject: &*ns(url), forKey: &*ns("NSLink")];
                append(title, linked);
            }
            let options: *mut AnyObject = msg_send![objc2::class!(NSMutableDictionary), new];
            let shown = ns(&super::display_version(version));
            let _: () = msg_send![options, setObject: &*shown, forKey: &*ns("ApplicationVersion")];
            let _: () = msg_send![options, setObject: credits, forKey: &*ns("Credits")];
            let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, orderFrontStandardAboutPanelWithOptions: options];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nightly_versions_read_like_the_old_about_panel() {
        assert_eq!(display_version("0.9.0-nightly.12"), "0.9.0 Nightly 12");
        assert_eq!(display_version("0.9.0"), "0.9.0");
        assert_eq!(display_version("0.9.0-nightly."), "0.9.0-nightly.");
    }

    #[test]
    fn release_notes_point_at_this_version() {
        assert_eq!(
            release_notes_url("https://ardia.dev/release-notes", "0.9.1").as_deref(),
            Some("https://ardia.dev/release-notes#0.9.1")
        );
        assert_eq!(release_notes_url("ftp://x/notes", "0.9.1"), None);
    }

    #[test]
    fn the_video_tour_shows_only_for_a_web_address_like_the_old_menu() {
        assert_eq!(
            video_tour_url_of(Some("https://diabrowser.com/tour")).as_deref(),
            Some("https://diabrowser.com/tour")
        );
        assert_eq!(
            video_tour_url_of(Some(" HTTP://ardia.dev/tour ")).as_deref(),
            Some("HTTP://ardia.dev/tour")
        );
        assert_eq!(video_tour_url_of(Some("")), None);
        assert_eq!(video_tour_url_of(None), None);
        assert_eq!(video_tour_url_of(Some("file:///tmp/tour.mp4")), None);
        assert_eq!(video_tour_url_of(Some("javascript:alert(1)")), None);
        assert_eq!(video_tour_url_of(Some("https://")), None);
    }

    #[test]
    fn an_emailed_page_carries_a_clean_link_and_its_title() {
        let link = email_page_link(
            Some("Docs & more"),
            "https://example.com/a?utm_source=news&id=7",
        )
        .expect("a web page can be emailed");
        assert_eq!(
            link,
            "mailto:?subject=Docs%20%26%20more&body=https%3A%2F%2Fexample.com%2Fa%3Fid%3D7"
        );
        assert_eq!(email_page_link(Some("Settings"), "ardia://settings"), None);
        let untitled = email_page_link(None, "https://example.com/").expect("a link");
        assert!(untitled.starts_with("mailto:?subject=https%3A%2F%2Fexample.com%2F&body="));
    }

    #[test]
    fn the_console_and_inspect_commands_run_the_old_apps_chrome_commands() {
        use std::sync::Arc;

        use ardia_engine::mock::MockCall;
        use ardia_engine::{BrowserEngine, MockBrowserEngine};

        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            ardia_state::BrowserState::from_session(
                ardia_state::persistence::session::SessionData::fresh(Default::default()),
                1_795_000_000_000,
            ),
            ardia_state::ids::IdGen::with_launch("devtools-panels"),
        ));
        let engine = Arc::new(MockBrowserEngine::started());
        let shared: Arc<dyn BrowserEngine> = engine.clone();
        let app = AppCoordinator::new(store, shared, crate::CoordinatorConfig::default());
        app.start();
        app.pump();
        let window = app.focused_window().expect("a window");
        app.dispatch_action(ardia_state::Action::NewTab {
            window,
            tab: ardia_state::NewTab {
                url: Some("https://devtools.example/".into()),
                ..ardia_state::NewTab::default()
            },
        })
        .expect("a page");
        app.pump();
        for (command, id) in [
            ("javaScriptConsole", IDC_DEV_TOOLS_CONSOLE),
            ("inspectElements", IDC_DEV_TOOLS_INSPECT),
        ] {
            app.run_command(command, None).expect("ran");
            let sent = engine.calls().into_iter().any(|call| {
                matches!(
                    call,
                    MockCall::TabAction(_, TabAction::ExecuteChromeCommand { command }) if command == id
                )
            });
            assert!(sent, "{command} runs Chrome command {id}");
        }
    }

    mod in_a_window {
        use std::sync::Arc;

        use ardia_state::Action;
        use ardia_state::settings::SettingsPatch;
        use ardia_state::windows::NewTabTarget;
        use ardia_ui::{OpenWindowTarget, UiHost};

        use crate::AppCoordinator;
        use crate::menu_bridge::CommandOutcome;

        fn opened(cx: &mut gpui::TestAppContext) -> (Arc<AppCoordinator>, ardia_state::WindowId) {
            let (app, window, _) = opened_with_engine(cx);
            (app, window)
        }

        fn opened_with_engine(
            cx: &mut gpui::TestAppContext,
        ) -> (
            Arc<AppCoordinator>,
            ardia_state::WindowId,
            Arc<ardia_engine::MockBrowserEngine>,
        ) {
            cx.update(ardia_ui::bind_global_keybindings);
            let store = Arc::new(ardia_state::BrowserStore::in_memory(
                ardia_state::BrowserState::from_session(
                    ardia_state::persistence::session::SessionData::fresh(Default::default()),
                    1_795_000_000_000,
                ),
                ardia_state::ids::IdGen::with_launch("menu-window"),
            ));
            let mock = Arc::new(ardia_engine::MockBrowserEngine::started());
            let engine: Arc<dyn ardia_engine::BrowserEngine> = mock.clone();
            let app = AppCoordinator::new(
                store,
                engine,
                crate::CoordinatorConfig {
                    background: true,
                    scratch: true,
                    ..crate::CoordinatorConfig::default()
                },
            );
            app.start();
            app.pump();
            let window = app.focused_window().expect("a window");
            let host: Arc<dyn UiHost> = app.clone();
            cx.update(|cx| {
                ardia_ui::open_browser_window(
                    host,
                    OpenWindowTarget {
                        window_id: window.clone(),
                        ..OpenWindowTarget::default()
                    },
                    cx,
                )
            })
            .expect("the window opens");
            settle(&app, cx);
            (app, window, mock)
        }

        fn settle(app: &AppCoordinator, cx: &mut gpui::TestAppContext) {
            for _ in 0..3 {
                app.pump();
                cx.run_until_parked();
            }
        }

        fn menu(app: &AppCoordinator, cx: &mut gpui::TestAppContext, command: &str) {
            assert!(matches!(
                app.run_menu_command(command, None),
                Ok(CommandOutcome::ForUi)
            ));
            settle(app, cx);
        }

        fn settings(app: &AppCoordinator, cx: &mut gpui::TestAppContext, patch: SettingsPatch) {
            app.dispatch_action(Action::UpdateSettings {
                patch,
                from_sync: false,
            })
            .expect("saved");
            settle(app, cx);
        }

        fn tabs(app: &AppCoordinator, window: &ardia_state::WindowId) -> usize {
            app.store()
                .snapshot()
                .view_tabs(window.as_str(), None)
                .len()
        }

        #[gpui::test]
        fn menu_copy_url_copies_the_clean_link_like_the_shortcut(cx: &mut gpui::TestAppContext) {
            let (app, window) = opened(cx);
            app.dispatch_action(Action::NewTab {
                window,
                tab: ardia_state::NewTab {
                    url: Some("https://shop.example/item?utm_source=mail&id=7".into()),
                    ..ardia_state::NewTab::default()
                },
            })
            .expect("a page");
            settle(&app, cx);
            menu(&app, cx, "copyUrl");
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some("https://shop.example/item?id=7"));
        }

        #[gpui::test]
        fn copying_the_url_of_a_page_still_waiting_for_its_first_document_is_counted(
            cx: &mut gpui::TestAppContext,
        ) {
            let _started = crate::telemetry::test_client::start(true);
            let (app, window, mock) = opened_with_engine(cx);
            let tab = app
                .dispatch_action(Action::NewTab {
                    window,
                    tab: ardia_state::NewTab {
                        url: Some("https://slow.example/".into()),
                        ..ardia_state::NewTab::default()
                    },
                })
                .expect("a page")
                .tab
                .expect("a tab");
            settle(&app, cx);
            let taken = || {
                ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref())
                    .get("url_copies_while_pending")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
            };
            let _ = taken();
            menu(&app, cx, "copyUrl");
            assert_eq!(taken(), 0);
            mock.set_awaiting_first_document(app.engine_tab(&tab).expect("a live tab"), true);
            menu(&app, cx, "copyUrl");
            assert_eq!(taken(), 1);
        }

        #[gpui::test]
        fn menu_new_tab_opens_the_new_tab_bar_when_that_is_the_setting(
            cx: &mut gpui::TestAppContext,
        ) {
            let (app, window) = opened(cx);
            settings(
                &app,
                cx,
                SettingsPatch::new().set("newTabOpens", "commandBar"),
            );
            let before = tabs(&app, &window);
            menu(&app, cx, "newTab");
            assert_eq!(
                tabs(&app, &window),
                before,
                "no tab until something is typed"
            );
            let bar = app
                .store()
                .snapshot()
                .window(window.as_str())
                .map(|w| w.chrome.command_bar.clone())
                .expect("a window");
            assert!(bar.open);
            assert!(matches!(
                bar.new_tab,
                Some(NewTabTarget::List | NewTabTarget::Into(_))
            ));
        }

        #[gpui::test]
        fn menu_new_tab_opens_the_custom_new_tab_page(cx: &mut gpui::TestAppContext) {
            let (app, window) = opened(cx);
            settings(
                &app,
                cx,
                SettingsPatch::new()
                    .set("newTabOpens", "page")
                    .set("newTabUrl", "https://home.example/"),
            );
            menu(&app, cx, "newTab");
            let shown = app
                .store()
                .snapshot()
                .active_tab(window.as_str())
                .map(|t| t.url.clone());
            assert_eq!(shown.as_deref(), Some("https://home.example/"));
        }
    }
}
