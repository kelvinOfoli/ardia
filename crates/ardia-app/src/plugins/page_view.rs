use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SCHEME: &str = "ardia-plugin";
pub const OFFLINE_POLICY: &str = "default-src 'self' ardia-plugin: data: blob: 'unsafe-inline' 'unsafe-eval'; connect-src 'self' ardia-plugin:; form-action 'self'; worker-src 'none'";
pub const MAX_FROM_PAGE: usize = 64 << 10;
pub const MAX_TO_PAGE: usize = 256 << 10;
pub const MESSAGES_PER_SECOND: usize = 100;
pub const MAX_PAGE_FILE: usize = 10 << 20;

pub type PageMessage = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub struct PageSpec {
    pub plugin: String,
    pub url: String,
    pub source: PageSource,
    pub offline: bool,
    pub context: Option<String>,
    pub theme_css: String,
    pub on_message: PageMessage,
}

pub fn relative_path(url: &str, plugin: &str) -> Option<String> {
    let rest = url.strip_prefix(&format!("{SCHEME}://"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !host.eq_ignore_ascii_case(plugin) || host.contains(['@', ':']) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let decoded: Vec<String> = path
        .split('/')
        .map(|part| {
            url::form_urlencoded::parse(format!("x={}", part.replace('+', "%2B")).as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        })
        .collect();
    let joined = decoded.join("/");
    super::manifest::is_plugin_path(&joined).then_some(joined)
}

pub fn mime_type(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "js" | "mjs" => "text/javascript",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSource {
    pub folder: PathBuf,
    pub identity: String,
    pub approval_id: String,
    pub approved: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    File(Vec<u8>),
    Missing,
    Refused,
    Mismatched,
    Busy,
}

pub const MAX_QUEUED_PAGE_FILES: usize = 64;

type FileJob = Box<dyn FnOnce() + Send>;

pub type PageFileJob = Box<dyn FnOnce(InFlight) + Send>;

pub struct InFlight(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

pub struct FileReader {
    send: std::sync::Mutex<std::sync::mpsc::SyncSender<crate::counted::Counted<FileJob>>>,
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
    limit: usize,
}

impl FileReader {
    pub fn start(name: &str, capacity: usize) -> Option<FileReader> {
        let (send, jobs) =
            std::sync::mpsc::sync_channel::<crate::counted::Counted<FileJob>>(capacity);
        crate::counted::thread_under(name, None, move || {
            for job in jobs {
                job.run(|job| job());
            }
        })
        .ok()
        .map(|()| FileReader {
            send: std::sync::Mutex::new(send),
            in_flight: Arc::default(),
            limit: capacity,
        })
    }

    fn permit(&self) -> Option<InFlight> {
        use std::sync::atomic::Ordering;
        let mut held = self.in_flight.load(Ordering::Acquire);
        loop {
            if held >= self.limit {
                return None;
            }
            match self.in_flight.compare_exchange_weak(
                held,
                held + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(InFlight(Arc::clone(&self.in_flight))),
                Err(now) => held = now,
            }
        }
    }

    pub fn submit(&self, job: PageFileJob) -> bool {
        let Some(permit) = self.permit() else {
            return false;
        };
        let job: FileJob = Box::new(move || job(permit));
        self.send
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .try_send(crate::counted::Counted::new(job))
            .is_ok()
    }
}

impl PageSource {
    pub fn bind(
        folder: &Path,
        identity: &str,
        approval_id: &str,
        approved: &str,
    ) -> Result<PageSource, String> {
        let opened = super::beneath::Folder::open_read_only(folder)
            .map_err(|_| "its folder can't be opened".to_owned())?;
        let opened_identity = opened
            .id()
            .map_err(|_| "its folder can't be read".to_owned())?;
        if opened_identity != identity {
            return Err("its folder was replaced since you approved it".to_owned());
        }
        let source = PageSource {
            folder: folder.to_path_buf(),
            identity: opened_identity,
            approval_id: approval_id.to_owned(),
            approved: approved.to_owned(),
        };
        source
            .approved(opened)
            .map(|_| source.clone())
            .ok_or_else(|| "it changed since you approved it".to_owned())
    }

    fn approved(&self, folder: super::beneath::Folder) -> Option<super::beneath::Folder> {
        if folder.id().ok()? != self.identity {
            return None;
        }
        let manifest = folder
            .read_bounded(
                super::manifest::MANIFEST_FILE,
                super::folders::MANIFEST_LIMIT as usize,
            )
            .ok()??;
        let text = String::from_utf8(manifest).ok()?;
        (super::records::approval_hash(&text, &self.approval_id) == self.approved).then_some(folder)
    }

    fn pinned_copy(&self, sha: &str) -> Option<super::official::PinnedCopy> {
        let plugin = self.folder.parent()?;
        let name = plugin.file_name()?.to_str()?;
        let copy = super::official::Store::new(plugin.parent()?.to_path_buf())
            .pinned_copy(name, sha)
            .ok()?;
        (copy.path == self.folder).then_some(copy)
    }

    pub fn read(&self, relative: &str) -> Served {
        let Some(sha) = super::official::sha_of_folder_id(&self.approval_id) else {
            let Some(folder) = super::beneath::Folder::open_read_only(&self.folder)
                .ok()
                .and_then(|f| self.approved(f))
            else {
                return Served::Refused;
            };
            return match folder.read_path_bounded(relative, MAX_PAGE_FILE) {
                Ok(Some(bytes)) => Served::File(bytes),
                Ok(None) => Served::Missing,
                Err(_) => Served::Refused,
            };
        };
        let Some(copy) = self.pinned_copy(sha) else {
            return Served::Refused;
        };
        let Some(folder) = self.approved(copy.folder) else {
            return Served::Refused;
        };
        match copy.pinned.read(&folder, relative, MAX_PAGE_FILE) {
            super::official::PinnedRead::File(bytes) => Served::File(bytes),
            super::official::PinnedRead::Missing => Served::Missing,
            super::official::PinnedRead::Refused => Served::Refused,
            super::official::PinnedRead::Mismatched => Served::Mismatched,
        }
    }
}

pub fn served_for(url: &str, plugin: &str, source: &PageSource) -> (Served, Option<String>) {
    match relative_path(url, plugin) {
        Some(path) => (source.read(&path), Some(path)),
        None => (Served::Missing, None),
    }
}

pub fn js_string(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

pub fn page_script(context: Option<&str>) -> String {
    let context = context.map_or_else(
        || "null".to_owned(),
        |c| format!("JSON.parse({})", js_string(c)),
    );
    format!(
        "(() => {{ const ardia = new EventTarget(); ardia.context = {context}; ardia.send = (message) => window.webkit.messageHandlers.ardia.postMessage(JSON.stringify(message)); Object.defineProperty(window, \"ardia\", {{ value: ardia, writable: false, configurable: false }}); }})();"
    )
}

pub const THEME_WORLD: &str = "ardia-theme";

pub fn theme_script(css: &str) -> String {
    format!(
        "(() => {{ const sheet = window.__ardiaThemeSheet || new CSSStyleSheet(); window.__ardiaThemeSheet = sheet; sheet.replaceSync({}); if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]; }})();",
        js_string(css)
    )
}

pub fn deliver_script(json: &str) -> String {
    format!(
        "if (window.ardia) window.ardia.dispatchEvent(new MessageEvent(\"message\", {{ data: JSON.parse({}) }}));",
        js_string(json)
    )
}

pub fn from_page(text: &str, view: &str) -> Option<String> {
    if text.len() > MAX_FROM_PAGE {
        return None;
    }
    let message: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(serde_json::json!({ "pageMessage": message, "view": view }).to_string())
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::time::Instant;

    use ardia_engine::NativeViewHandle;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, Sel};
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{
        AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, class,
        define_class, msg_send, sel,
    };
    use objc2_foundation::{
        NSData, NSDictionary, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL,
        NSURLRequest,
    };
    use objc2_web_kit::{
        WKContentWorld, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
        WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask,
        WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
        WKWebViewConfiguration, WKWebsiteDataStore,
    };

    use super::*;

    pub struct SchemeIvars {
        plugin: String,
        source: PageSource,
        policy: Option<String>,
    }

    type Job = Box<dyn FnOnce() + Send>;

    fn off_main(job: PageFileJob) -> bool {
        static READER: std::sync::OnceLock<Option<FileReader>> = std::sync::OnceLock::new();
        READER
            .get_or_init(|| FileReader::start("ardia-plugin-page-files", MAX_QUEUED_PAGE_FILES))
            .as_ref()
            .is_some_and(|reader| reader.submit(job))
    }

    fn on_main(job: Job) {
        crate::counted::main_queue::later_under(
            crate::counted::token(),
            std::time::Duration::ZERO,
            job,
        );
    }

    type Task = Retained<ProtocolObject<dyn WKURLSchemeTask>>;
    type Cancelled = std::sync::Arc<std::sync::atomic::AtomicBool>;

    thread_local! {
        static SERVING: RefCell<HashMap<u64, (Task, Cancelled)>> = RefCell::new(HashMap::new());
        static NEXT_TASK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ArdiaGpuiPluginSchemeHandler"]
        #[ivars = SchemeIvars]
        pub struct SchemeHandler;

        unsafe impl NSObjectProtocol for SchemeHandler {}

        unsafe impl WKURLSchemeHandler for SchemeHandler {
            #[unsafe(method(webView:startURLSchemeTask:))]
            unsafe fn start(&self, _web: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
                self.serve(task);
            }

            #[unsafe(method(webView:stopURLSchemeTask:))]
            unsafe fn stop(&self, _web: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
                SERVING.with(|serving| {
                    serving.borrow_mut().retain(|_, (kept, cancelled)| {
                        let stopped = std::ptr::eq(&**kept, task);
                        if stopped {
                            cancelled.store(true, std::sync::atomic::Ordering::Release);
                        }
                        !stopped
                    });
                });
            }
        }
    );

    impl SchemeHandler {
        fn create(mtm: MainThreadMarker, ivars: SchemeIvars) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ivars);
            unsafe { msg_send![super(this), init] }
        }

        fn serve(&self, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            let ivars = self.ivars();
            let request = unsafe { task.request() };
            let Some(url) = request.URL() else {
                return;
            };
            let text = url
                .absoluteString()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let id = NEXT_TASK.with(|next| {
                let id = next.get().wrapping_add(1);
                next.set(id);
                id
            });
            let cancelled = Cancelled::default();
            SERVING.with(|serving| {
                serving
                    .borrow_mut()
                    .insert(id, (task.retain(), cancelled.clone()))
            });
            let plugin = ivars.plugin.clone();
            let source = ivars.source.clone();
            let policy = ivars.policy.clone();
            let answer_policy = policy.clone();
            let consent = ardia_telemetry::counts::consent_in_scope();
            let queued = off_main(Box::new(move |permit| {
                let stopped = || cancelled.load(std::sync::atomic::Ordering::Acquire);
                if stopped() {
                    return;
                }
                let (served, path) = served_for(&text, &plugin, &source);
                if served == Served::Refused {
                    ardia_telemetry::counts::add_for(
                        consent.as_ref(),
                        "plugin_page_files_refused",
                        1,
                    );
                }
                if served == Served::Mismatched {
                    ardia_telemetry::counts::add_for(
                        consent.as_ref(),
                        "plugin_page_files_mismatched",
                        1,
                    );
                }
                if stopped() {
                    return;
                }
                on_main(Box::new(move || {
                    finish(id, served, path, answer_policy);
                    drop(permit);
                }));
            }));
            if !queued {
                finish(id, Served::Busy, None, policy);
            }
        }
    }

    fn finish(id: u64, served: Served, path: Option<String>, policy: Option<String>) {
        let Some((task, _)) = SERVING.with(|serving| serving.borrow_mut().remove(&id)) else {
            return;
        };
        let Some(url) = (unsafe { task.request() }).URL() else {
            return;
        };
        let (status, body, kind) = match (served, path) {
            (Served::File(bytes), Some(path)) => (200, bytes, mime_type(&path)),
            (Served::Busy, _) => (503, b"Busy".to_vec(), "text/plain; charset=utf-8"),
            (Served::Mismatched, _) => (403, b"Forbidden".to_vec(), "text/plain; charset=utf-8"),
            _ => (404, b"Not found".to_vec(), "text/plain; charset=utf-8"),
        };
        let mut headers: Vec<(&str, String)> = vec![
            ("content-type", kind.to_owned()),
            ("content-length", body.len().to_string()),
            ("cache-control", "no-store".into()),
            ("x-content-type-options", "nosniff".into()),
        ];
        if let Some(policy) = &policy {
            headers.push(("content-security-policy", policy.clone()));
            headers.push(("x-dns-prefetch-control", "off".into()));
        }
        let keys: Vec<Retained<NSString>> =
            headers.iter().map(|(k, _)| NSString::from_str(k)).collect();
        let values: Vec<Retained<NSString>> =
            headers.iter().map(|(_, v)| NSString::from_str(v)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let value_refs: Vec<&NSString> = values.iter().map(|v| &**v).collect();
        let fields = NSDictionary::from_slices(&key_refs, &value_refs);
        let version = NSString::from_str("HTTP/1.1");
        let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            status,
            Some(&version),
            Some(&fields),
        );
        let Some(response) = response else {
            return;
        };
        unsafe {
            task.didReceiveResponse(&response);
            task.didReceiveData(&NSData::with_bytes(&body));
            task.didFinish();
        }
    }

    pub fn scheme_handler(
        mtm: MainThreadMarker,
        plugin: &str,
        source: PageSource,
        offline: bool,
    ) -> Retained<SchemeHandler> {
        SchemeHandler::create(
            mtm,
            SchemeIvars {
                plugin: plugin.to_owned(),
                source,
                policy: offline.then(|| OFFLINE_POLICY.to_owned()),
            },
        )
    }

    pub struct BridgeIvars {
        plugin: String,
        view: String,
        on_message: PageMessage,
        window: RefCell<(Instant, usize)>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ArdiaGpuiPluginPageBridge"]
        #[ivars = BridgeIvars]
        pub struct PageBridge;

        unsafe impl NSObjectProtocol for PageBridge {}

        unsafe impl WKScriptMessageHandler for PageBridge {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            unsafe fn received(
                &self,
                _controller: &WKUserContentController,
                message: &WKScriptMessage,
            ) {
                self.forward(message);
            }
        }

        unsafe impl WKNavigationDelegate for PageBridge {
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            unsafe fn decide(
                &self,
                _web: &WKWebView,
                action: &WKNavigationAction,
                handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let allowed = self.allows(action);
                handler.call((if allowed {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            }
        }
    );

    impl PageBridge {
        fn create(mtm: MainThreadMarker, ivars: BridgeIvars) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ivars);
            unsafe { msg_send![super(this), init] }
        }

        fn allows(&self, action: &WKNavigationAction) -> bool {
            let url = unsafe { action.request().URL() }
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let main = unsafe { action.targetFrame() }.is_some_and(|f| unsafe { f.isMainFrame() });
            if url.starts_with("about:") && !main {
                return true;
            }
            unsafe { action.targetFrame() }.is_some()
                && relative_path(&url, &self.ivars().plugin).is_some()
        }

        fn forward(&self, message: &WKScriptMessage) {
            let ivars = self.ivars();
            let frame = unsafe { message.frameInfo() };
            let origin = unsafe { frame.securityOrigin() };
            let same = unsafe { frame.isMainFrame() }
                && unsafe { origin.protocol() }.to_string() == SCHEME
                && unsafe { origin.host() }
                    .to_string()
                    .eq_ignore_ascii_case(&ivars.plugin);
            if !same {
                return;
            }
            {
                let mut window = ivars.window.borrow_mut();
                if window.0.elapsed().as_secs_f32() >= 1.0 {
                    *window = (Instant::now(), 0);
                }
                window.1 += 1;
                if window.1 > MESSAGES_PER_SECOND {
                    return;
                }
            }
            let body = unsafe { message.body() };
            let Some(text) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else {
                return;
            };
            if let Some(line) = from_page(&text, &ivars.view) {
                (ivars.on_message)(line);
            }
        }
    }

    fn background() -> bool {
        std::env::var("ARDIA_BACKGROUND").is_ok_and(|v| !v.is_empty() && v != "0")
    }

    fn responds(object: &AnyObject, selector: Sel) -> bool {
        let answer: Bool = unsafe { msg_send![object, respondsToSelector: selector] };
        answer.as_bool()
    }

    fn knows_offline(preferences: &AnyObject, configuration: &AnyObject) -> bool {
        responds(preferences, sel!(_setPeerConnectionEnabled:))
            && responds(preferences, sel!(_peerConnectionEnabled))
            && responds(configuration, sel!(_setAllowedNetworkHosts:))
            && responds(configuration, sel!(_allowedNetworkHosts))
    }

    pub fn offline_held(configuration: &WKWebViewConfiguration) -> bool {
        let preferences = unsafe { configuration.preferences() };
        let (preferences, configuration): (&AnyObject, &AnyObject) =
            (preferences.as_ref(), configuration.as_ref());
        if !knows_offline(preferences, configuration) {
            return false;
        }
        let peers: Bool = unsafe { msg_send![preferences, _peerConnectionEnabled] };
        let hosts: Option<Retained<AnyObject>> =
            unsafe { msg_send![configuration, _allowedNetworkHosts] };
        let Some(hosts) = hosts else {
            return false;
        };
        let count: usize = unsafe { msg_send![&*hosts, count] };
        !peers.as_bool() && count == 0
    }

    pub fn hold_offline(configuration: &WKWebViewConfiguration) -> bool {
        let preferences = unsafe { configuration.preferences() };
        let (prefs, config): (&AnyObject, &AnyObject) =
            (preferences.as_ref(), configuration.as_ref());
        if !knows_offline(prefs, config) {
            return false;
        }
        unsafe {
            let _: () = msg_send![prefs, _setPeerConnectionEnabled: Bool::NO];
            let empty: Retained<AnyObject> = msg_send![class!(NSSet), set];
            let _: () = msg_send![config, _setAllowedNetworkHosts: &*empty];
        }
        offline_held(configuration)
    }

    struct Page {
        plugin: String,
        url: String,
        context: Option<String>,
        theme_css: String,
        web: Retained<WKWebView>,
        _bridge: Retained<PageBridge>,
        _scheme: Retained<SchemeHandler>,
    }

    thread_local! {
        static PAGES: RefCell<HashMap<String, Page>> = RefCell::new(HashMap::new());
    }

    fn build(mtm: MainThreadMarker, key: &str, spec: &PageSpec) -> Option<Page> {
        let scheme = scheme_handler(mtm, &spec.plugin, spec.source.clone(), spec.offline);
        let bridge = PageBridge::create(
            mtm,
            BridgeIvars {
                plugin: spec.plugin.clone(),
                view: key.to_owned(),
                on_message: Arc::clone(&spec.on_message),
                window: RefCell::new((Instant::now(), 0)),
            },
        );
        unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            configuration.setURLSchemeHandler_forURLScheme(
                Some(ProtocolObject::from_ref(&*scheme)),
                &NSString::from_str(SCHEME),
            );
            if spec.offline && !hold_offline(&configuration) {
                log::warn!(
                    "[plugins] {}'s page isn't shown: this macOS can't hold a page without network offline",
                    spec.plugin
                );
                return None;
            }
            let controller = configuration.userContentController();
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(&page_script(spec.context.as_deref())),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            );
            controller.addUserScript(&script);
            controller.addUserScript(&theme_user_script(mtm, &spec.theme_css));
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*bridge),
                &NSString::from_str("ardia"),
            );
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 400.0));
            let web = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                frame,
                &configuration,
            );
            if spec.offline && !offline_held(&web.configuration()) {
                log::warn!(
                    "[plugins] {}'s page isn't shown: its web view didn't keep the offline settings",
                    spec.plugin
                );
                return None;
            }
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*bridge)));
            if background() && responds(&web, sel!(_setWindowOcclusionDetectionEnabled:)) {
                let _: () = msg_send![&web, _setWindowOcclusionDetectionEnabled: false];
            }
            let url = NSURL::URLWithString(&NSString::from_str(&spec.url))?;
            web.loadRequest(&NSURLRequest::requestWithURL(&url));
            Some(Page {
                plugin: spec.plugin.clone(),
                url: spec.url.clone(),
                context: spec.context.clone(),
                theme_css: spec.theme_css.clone(),
                web,
                _bridge: bridge,
                _scheme: scheme,
            })
        }
    }

    pub fn view_for(key: &str, spec: &PageSpec) -> Option<NativeViewHandle> {
        let mtm = MainThreadMarker::new()?;
        PAGES.with(|pages| {
            let mut pages = pages.borrow_mut();
            let fresh = pages
                .get(key)
                .is_none_or(|p| p.url != spec.url || p.plugin != spec.plugin);
            if fresh {
                if let Some(old) = pages.remove(key) {
                    old.web.removeFromSuperview();
                }
                let page = build(mtm, key, spec)?;
                pages.insert(key.to_owned(), page);
            } else if let Some(page) = pages.get_mut(key)
                && page.theme_css != spec.theme_css
            {
                page.theme_css = spec.theme_css.clone();
                restyle(mtm, page);
            }
            pages
                .get(key)
                .map(|p| NativeViewHandle(Retained::as_ptr(&p.web) as *mut std::ffi::c_void))
        })
    }

    fn theme_world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
        unsafe { WKContentWorld::worldWithName(&NSString::from_str(THEME_WORLD), mtm) }
    }

    fn theme_user_script(mtm: MainThreadMarker, css: &str) -> Retained<WKUserScript> {
        unsafe {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(&theme_script(css)),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &theme_world(mtm),
            )
        }
    }

    fn restyle(mtm: MainThreadMarker, page: &Page) {
        unsafe {
            let controller = page.web.configuration().userContentController();
            controller.removeAllUserScripts();
            controller.addUserScript(
                &WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(&page_script(page.context.as_deref())),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                ),
            );
            controller.addUserScript(&theme_user_script(mtm, &page.theme_css));
            page.web
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&theme_script(&page.theme_css)),
                    None,
                    &theme_world(mtm),
                    None,
                );
        }
    }

    pub fn release(key: &str) {
        PAGES.with(|pages| {
            if let Some(page) = pages.borrow_mut().remove(key) {
                unsafe {
                    page.web
                        .configuration()
                        .userContentController()
                        .removeScriptMessageHandlerForName(&NSString::from_str("ardia"));
                    page.web.removeFromSuperview();
                }
            }
        });
    }

    pub fn release_plugin(plugin: &str) {
        let keys: Vec<String> = PAGES.with(|pages| {
            pages
                .borrow()
                .iter()
                .filter(|(_, p)| p.plugin == plugin)
                .map(|(k, _)| k.clone())
                .collect()
        });
        for key in keys {
            release(&key);
        }
    }

    pub fn post(plugin: &str, view: Option<&str>, json: &str) -> bool {
        let script = NSString::from_str(&deliver_script(json));
        PAGES.with(|pages| {
            let pages = pages.borrow();
            let mut sent = false;
            for (key, page) in pages.iter() {
                if page.plugin != plugin || view.is_some_and(|v| v != key) {
                    continue;
                }
                unsafe { page.web.evaluateJavaScript_completionHandler(&script, None) };
                sent = true;
            }
            sent
        })
    }

    pub fn count() -> usize {
        PAGES.with(|pages| pages.borrow().len())
    }
}

#[cfg(target_os = "macos")]
pub use mac::{
    SchemeHandler, count, hold_offline, offline_held, post, release, release_plugin,
    scheme_handler, view_for,
};

#[cfg(not(target_os = "macos"))]
pub fn view_for(_: &str, _: &PageSpec) -> Option<ardia_engine::NativeViewHandle> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn release(_: &str) {}

#[cfg(not(target_os = "macos"))]
pub fn release_plugin(_: &str) {}

#[cfg(not(target_os = "macos"))]
pub fn post(_: &str, _: Option<&str>, _: &str) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn count() -> usize {
    0
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn scheme_paths_stay_inside_the_plugin() {
        assert_eq!(
            relative_path("ardia-plugin://notes/page/index.html", "notes").as_deref(),
            Some("page/index.html")
        );
        assert_eq!(
            relative_path("ardia-plugin://notes/a%20b.js?x=1", "notes").as_deref(),
            Some("a b.js")
        );
        assert_eq!(relative_path("ardia-plugin://notes/../x", "notes"), None);
        assert_eq!(relative_path("ardia-plugin://other/x", "notes"), None);
        assert_eq!(relative_path("https://notes/x", "notes"), None);
        assert_eq!(mime_type("a/b.MJS"), "text/javascript");
        assert_eq!(mime_type("x.bin"), "application/octet-stream");
    }

    fn approved_folder(root: &Path) -> (PathBuf, PageSource) {
        let folder = root.join("notes");
        std::fs::create_dir_all(folder.join("lib")).unwrap();
        let manifest = r#"{"manifest":2,"name":"notes","title":"Notes"}"#;
        std::fs::write(folder.join("plugin.json"), manifest).unwrap();
        std::fs::write(folder.join("index.html"), "<p>hi</p>").unwrap();
        std::fs::write(folder.join("lib/app.js"), "1").unwrap();
        let id = super::super::folders::folder_id(&folder).unwrap();
        let approved = super::super::records::approval_hash(manifest, &id);
        let source = PageSource::bind(&folder, &id, &id, &approved).unwrap();
        (folder, source)
    }

    #[test]
    fn a_page_file_is_read_beneath_the_approved_folder_and_within_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (folder, source) = approved_folder(&root);
        assert_eq!(
            source.read("index.html"),
            Served::File(b"<p>hi</p>".to_vec())
        );
        assert_eq!(source.read("lib/app.js"), Served::File(b"1".to_vec()));
        assert_eq!(source.read("missing.js"), Served::Missing);
        assert_eq!(source.read("nowhere/missing.js"), Served::Missing);
        let at_limit = std::fs::File::create(folder.join("at.bin")).unwrap();
        at_limit.set_len(MAX_PAGE_FILE as u64).unwrap();
        assert!(
            matches!(source.read("at.bin"), Served::File(bytes) if bytes.len() == MAX_PAGE_FILE)
        );
        let over = std::fs::File::create(folder.join("over.bin")).unwrap();
        over.set_len(MAX_PAGE_FILE as u64 + 1).unwrap();
        assert_eq!(source.read("over.bin"), Served::Refused);
        std::os::unix::fs::symlink(folder.join("index.html"), folder.join("alias.html")).unwrap();
        assert_eq!(source.read("alias.html"), Served::Refused);
        std::os::unix::fs::symlink(folder.join("lib"), folder.join("linked")).unwrap();
        assert_eq!(source.read("linked/app.js"), Served::Refused);
        let fifo = std::ffi::CString::new(folder.join("pipe.js").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(source.read("pipe.js"), Served::Refused);
        std::fs::create_dir(folder.join("dir.js")).unwrap();
        assert_eq!(source.read("dir.js"), Served::Refused);
    }

    #[test]
    fn a_page_file_is_refused_once_its_folder_or_manifest_changed_after_approval() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (folder, source) = approved_folder(&root);
        std::fs::write(
            folder.join("plugin.json"),
            r#"{"manifest":2,"name":"notes","title":"Notes","sidecar":{"run":["x"]}}"#,
        )
        .unwrap();
        assert_eq!(source.read("index.html"), Served::Refused);
        let (folder, source) = approved_folder(&root.join("again"));
        let manifest = std::fs::read(folder.join("plugin.json")).unwrap();
        std::fs::rename(&folder, root.join("moved")).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), manifest).unwrap();
        std::fs::write(folder.join("index.html"), "<p>swapped</p>").unwrap();
        assert_eq!(source.read("index.html"), Served::Refused);
        std::fs::remove_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(root.join("moved"), &folder).unwrap();
        assert_eq!(source.read("index.html"), Served::Refused);
        assert!(
            PageSource::bind(
                &folder,
                &source.identity,
                &source.approval_id,
                &source.approved
            )
            .is_err()
        );
    }

    #[test]
    fn the_page_file_reader_refuses_work_past_its_bound() {
        let reader = FileReader::start("ardia-test-page-files", 2).unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, began) = std::sync::mpsc::channel::<()>();
        assert!(reader.submit(Box::new(move |_permit| {
            let _ = started.send(());
            let _ = held.recv();
        })));
        began
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the worker took the first job");
        assert!(
            reader.submit(Box::new(|_permit| {})),
            "one job waits in the queue"
        );
        assert!(
            !reader.submit(Box::new(|_permit| {})),
            "a full queue refuses the next"
        );
        release.send(()).unwrap();
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut sent = false;
        while !sent && std::time::Instant::now() < deadline {
            let done = done.clone();
            sent = reader.submit(Box::new(move |_permit| {
                let _ = done.send(());
            }));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(sent, "the queue takes work again once it drains");
        finished
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the drained queue runs new work");
    }

    #[test]
    fn a_finished_page_file_holds_its_place_until_its_answer_is_delivered() {
        let reader = FileReader::start("ardia-test-page-answers", 1).unwrap();
        let (deliver, delivered) = std::sync::mpsc::channel::<InFlight>();
        assert!(reader.submit(Box::new(move |permit| {
            let _ = deliver.send(permit);
        })));
        let waiting = delivered
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the worker finished the read");
        assert!(
            !reader.submit(Box::new(|_permit| {})),
            "a body waiting for the main thread still counts against the bound"
        );
        drop(waiting);
        assert!(
            reader.submit(Box::new(|_permit| {})),
            "delivering the answer frees its place"
        );
    }

    #[test]
    fn binding_refuses_a_folder_swapped_in_between_approval_and_the_view() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let folder = root.join("notes");
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = r#"{"manifest":2,"name":"notes","title":"Notes"}"#;
        std::fs::write(folder.join("plugin.json"), manifest).unwrap();
        let approved_identity = super::super::folders::folder_identity(&folder).unwrap();
        let approved = super::super::records::approval_hash(manifest, &approved_identity);
        std::fs::rename(&folder, root.join("approved")).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), manifest).unwrap();
        std::fs::write(folder.join("index.html"), "<p>swapped</p>").unwrap();
        assert!(
            PageSource::bind(&folder, &approved_identity, &approved_identity, &approved).is_err(),
            "the folder now at the path isn't the one approved"
        );
        let swapped = super::super::folders::folder_identity(&folder).unwrap();
        assert!(
            PageSource::bind(&folder, &swapped, &approved_identity, &approved).is_ok(),
            "the positive control binds when the identities agree"
        );
    }

    #[test]
    fn page_files_open_a_folder_another_user_owns_read_only() {
        let system = std::path::Path::new("/usr/lib");
        assert!(super::super::beneath::Folder::open(system).is_err());
        let opened = super::super::beneath::Folder::open_read_only(system).unwrap();
        assert_eq!(
            opened.id().unwrap(),
            super::super::folders::folder_identity(system).unwrap()
        );
    }

    #[test]
    fn page_messages_are_wrapped_with_their_view() {
        assert_eq!(
            from_page("{\"a\":1}", "v1").unwrap(),
            r#"{"pageMessage":{"a":1},"view":"v1"}"#
        );
        assert!(from_page("not json", "v").is_none());
        assert!(page_script(Some("{\"tab\":1}")).contains("JSON.parse(\"{\\\"tab\\\":1}\")"));
        assert!(deliver_script("{}").starts_with("if (window.ardia)"));
    }

    #[test]
    fn the_theme_script_adopts_one_sheet_and_replaces_it_live() {
        let script = theme_script(":root { --ardia-accent: #FF00AA; }");
        assert!(script.contains("adoptedStyleSheets"));
        assert!(script.contains("replaceSync(\":root { --ardia-accent: #FF00AA; }\")"));
        assert!(!script.contains("createElement"));
    }
}
