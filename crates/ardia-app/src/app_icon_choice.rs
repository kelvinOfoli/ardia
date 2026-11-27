use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULTS_KEY: &str = "ACAppIcon";

pub const PREVIEW_PIXELS: isize = 112;

pub struct Variant {
    pub id: &'static str,
    pub name: &'static str,
    pub flat: bool,
    pub artwork: Option<&'static [u8]>,
}

macro_rules! art {
    ($name:literal) => {
        Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/resources/app-icons/",
            $name,
            ".png"
        )) as &'static [u8])
    };
}

pub const VARIANTS: [Variant; 15] = [
    Variant {
        id: "default",
        name: "Default",
        flat: false,
        artwork: None,
    },
    Variant {
        id: "midnight",
        name: "Midnight",
        flat: false,
        artwork: art!("midnight"),
    },
    Variant {
        id: "daylight",
        name: "Daylight",
        flat: false,
        artwork: art!("daylight"),
    },
    Variant {
        id: "plum",
        name: "Plum",
        flat: false,
        artwork: art!("plum"),
    },
    Variant {
        id: "ocean",
        name: "Ocean",
        flat: false,
        artwork: art!("ocean"),
    },
    Variant {
        id: "mono",
        name: "Mono",
        flat: false,
        artwork: art!("mono"),
    },
    Variant {
        id: "noir",
        name: "Noir",
        flat: false,
        artwork: art!("noir"),
    },
    Variant {
        id: "default-flat",
        name: "Default",
        flat: true,
        artwork: art!("default-flat"),
    },
    Variant {
        id: "midnight-flat",
        name: "Midnight",
        flat: true,
        artwork: art!("midnight-flat"),
    },
    Variant {
        id: "daylight-flat",
        name: "Daylight",
        flat: true,
        artwork: art!("daylight-flat"),
    },
    Variant {
        id: "plum-flat",
        name: "Plum",
        flat: true,
        artwork: art!("plum-flat"),
    },
    Variant {
        id: "ocean-flat",
        name: "Ocean",
        flat: true,
        artwork: art!("ocean-flat"),
    },
    Variant {
        id: "mono-flat",
        name: "Mono",
        flat: true,
        artwork: art!("mono-flat"),
    },
    Variant {
        id: "noir-flat",
        name: "Noir",
        flat: true,
        artwork: art!("noir-flat"),
    },
    Variant {
        id: "classic",
        name: "Classic",
        flat: false,
        artwork: art!("classic"),
    },
];

pub fn known(id: &str) -> bool {
    VARIANTS.iter().any(|variant| variant.id == id)
}

pub fn checked(saved: Option<&str>) -> &'static str {
    saved
        .and_then(|id| VARIANTS.iter().find(|variant| variant.id == id))
        .map_or("default", |variant| variant.id)
}

fn previews() -> &'static Mutex<HashMap<&'static str, Arc<gpui::Image>>> {
    static PREVIEWS: OnceLock<Mutex<HashMap<&'static str, Arc<gpui::Image>>>> = OnceLock::new();
    PREVIEWS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn preview(id: &str) -> Option<Arc<gpui::Image>> {
    let variant = VARIANTS.iter().find(|variant| variant.id == id)?;
    let mut cache = previews().lock().ok()?;
    if let Some(found) = cache.get(variant.id) {
        return Some(Arc::clone(found));
    }
    let bytes = match variant.artwork {
        Some(bytes) => bytes.to_vec(),
        None => platform::bundle_icon_png()?,
    };
    let image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes));
    cache.insert(variant.id, Arc::clone(&image));
    Some(image)
}

pub const DEV_BUNDLE_ICON: &str = "AppIcon-Dev";

pub fn restyles_icons(theme: Option<&str>) -> bool {
    theme.is_some_and(|theme| theme.starts_with("Tinted") || theme.starts_with("Clear"))
}

pub fn shown_for(
    saved: &'static str,
    theme: Option<&str>,
    bundle_icon: Option<&str>,
) -> &'static str {
    if bundle_icon == Some(DEV_BUNDLE_ICON) || restyles_icons(theme) {
        "default"
    } else {
        saved
    }
}

pub fn current() -> &'static str {
    checked(platform::saved().as_deref())
}

pub fn shown() -> &'static str {
    shown_for(
        current(),
        platform::icon_theme().as_deref(),
        platform::bundle_icon_name().as_deref(),
    )
}

pub fn set(id: &str, apply: bool) {
    if !known(id) {
        return;
    }
    platform::save(id);
    if apply {
        platform::apply(shown(), true);
    }
    platform::announce(id);
}

pub fn restore() {
    platform::note_launch();
    platform::watch_icon_style();
    platform::apply(shown(), false);
}

pub fn restyle() {
    ardia_telemetry::counts::count("app_icon_restyles");
    platform::apply(shown(), false);
}

pub fn on_bundle() -> Option<&'static str> {
    platform::on_bundle(shown())
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    use std::ffi::c_void;
    use std::sync::atomic::AtomicU64;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject};
    use objc2::{AnyThread, class, define_class, msg_send, sel};
    use objc2_foundation::{NSArray, NSData, NSPoint, NSRect, NSSize, NSString};

    use super::{DEFAULTS_KEY, PREVIEW_PIXELS, VARIANTS};
    use crate::bundle_icon::{BundleIconWriter, IconDisk, WRITTEN_KEY};

    fn defaults() -> Option<Retained<AnyObject>> {
        unsafe { msg_send![class!(NSUserDefaults), standardUserDefaults] }
    }

    pub fn saved() -> Option<String> {
        let defaults = defaults()?;
        let key = NSString::from_str(DEFAULTS_KEY);
        let value: Option<Retained<NSString>> =
            unsafe { msg_send![&*defaults, stringForKey: &*key] };
        value.map(|value| value.to_string())
    }

    pub fn save(id: &str) {
        let Some(defaults) = defaults() else {
            return;
        };
        let key = NSString::from_str(DEFAULTS_KEY);
        let value = NSString::from_str(id);
        let _: () = unsafe { msg_send![&*defaults, setObject: &*value, forKey: &*key] };
    }

    fn app() -> Option<Retained<AnyObject>> {
        unsafe { msg_send![class!(NSApplication), sharedApplication] }
    }

    fn main_bundle() -> Option<Retained<AnyObject>> {
        unsafe { msg_send![class!(NSBundle), mainBundle] }
    }

    fn info_string(key: &str) -> Option<String> {
        let bundle = main_bundle()?;
        let key = NSString::from_str(key);
        let value: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*bundle, objectForInfoDictionaryKey: &*key] };
        let value = value?;
        let is_string: Bool = unsafe { msg_send![&*value, isKindOfClass: class!(NSString)] };
        is_string
            .as_bool()
            .then(|| unsafe { &*(Retained::as_ptr(&value) as *const NSString) }.to_string())
    }

    pub fn bundle_icon_name() -> Option<String> {
        info_string("CFBundleIconName")
    }

    pub fn icon_theme() -> Option<String> {
        let defaults = defaults()?;
        let key = NSString::from_str("AppleIconAppearanceTheme");
        let value: Option<Retained<NSString>> =
            unsafe { msg_send![&*defaults, stringForKey: &*key] };
        value.map(|value| value.to_string())
    }

    fn bundle_path() -> Option<PathBuf> {
        let bundle = main_bundle()?;
        let path: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundlePath] };
        let path = PathBuf::from(path?.to_string());
        (path.extension().is_some_and(|ext| ext == "app")).then_some(path)
    }

    fn image_of(id: &str) -> Option<Retained<AnyObject>> {
        let bytes = VARIANTS
            .iter()
            .find(|variant| variant.id == id)
            .and_then(|variant| variant.artwork)?;
        let data = NSData::with_bytes(bytes);
        let alloc: objc2::rc::Allocated<AnyObject> = unsafe { msg_send![class!(NSImage), alloc] };
        unsafe { msg_send![alloc, initWithData: &*data] }
    }

    fn resource_icon() -> Option<Retained<AnyObject>> {
        let bundle = main_bundle()?;
        let name = NSString::from_str("AppIcon");
        unsafe { msg_send![&*bundle, imageForResource: &*name] }
    }

    fn set_app_icon(image: Option<&AnyObject>) {
        let Some(app) = app() else {
            return;
        };
        let shown: *const AnyObject = image.map_or(std::ptr::null(), |image| image);
        let _: () = unsafe { msg_send![&*app, setApplicationIconImage: shown] };
    }

    struct BundleDisk {
        path: PathBuf,
        written_key: String,
        reregisters: bool,
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSRegisterURL(url: *const c_void, update: u8) -> i32;
    }

    fn reregister(path: &std::path::Path) -> bool {
        let url = objc2_foundation::NSURL::fileURLWithPath_isDirectory(
            &NSString::from_str(&path.to_string_lossy()),
            true,
        );
        let status = unsafe { LSRegisterURL(Retained::as_ptr(&url).cast(), 1) };
        if status != 0 {
            log::debug!("[app-icon] LaunchServices didn't take the helper's icon: {status}");
        }
        status == 0
    }

    impl IconDisk for BundleDisk {
        fn written(&self) -> Vec<(String, String)> {
            let Some(defaults) = defaults() else {
                return Vec::new();
            };
            let key = NSString::from_str(&self.written_key);
            let list: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![&*defaults, arrayForKey: &*key] };
            let Some(list) = list else {
                return Vec::new();
            };
            list.iter()
                .filter_map(|pair| {
                    let is_array: Bool =
                        unsafe { msg_send![&*pair, isKindOfClass: class!(NSArray)] };
                    if !is_array.as_bool() {
                        return None;
                    }
                    let pair = unsafe { &*(Retained::as_ptr(&pair) as *const NSArray<AnyObject>) };
                    let text = |at: usize| {
                        let item = pair.iter().nth(at)?;
                        let is_string: Bool =
                            unsafe { msg_send![&*item, isKindOfClass: class!(NSString)] };
                        is_string.as_bool().then(|| {
                            unsafe { &*(Retained::as_ptr(&item) as *const NSString) }.to_string()
                        })
                    };
                    (pair.len() == 2)
                        .then(|| Some((text(0)?, text(1)?)))
                        .flatten()
                })
                .collect()
        }

        fn remember(&self, written: Vec<(String, String)>) {
            let Some(defaults) = defaults() else {
                return;
            };
            let pairs: Vec<Retained<NSArray<NSString>>> = written
                .iter()
                .map(|(fp, id)| {
                    NSArray::from_retained_slice(&[NSString::from_str(fp), NSString::from_str(id)])
                })
                .collect();
            let list = NSArray::from_retained_slice(&pairs);
            let key = NSString::from_str(&self.written_key);
            let _: () = unsafe { msg_send![&*defaults, setObject: &*list, forKey: &*key] };
        }

        fn fingerprint(&self) -> Option<String> {
            crate::bundle_icon::fingerprint(&self.path)
        }

        fn writable(&self) -> bool {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::CString::new(self.path.as_os_str().as_bytes())
                .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
        }

        fn set_icon(&self, id: Option<&str>) -> bool {
            let image = match id {
                Some(id) => match image_of(id) {
                    Some(image) => Some(image),
                    None => return false,
                },
                None => None,
            };
            let workspace: Retained<AnyObject> =
                unsafe { msg_send![class!(NSWorkspace), sharedWorkspace] };
            let path = NSString::from_str(&self.path.to_string_lossy());
            let shown: *const AnyObject = image.as_deref().map_or(std::ptr::null(), |image| image);
            let done: Bool =
                unsafe { msg_send![&*workspace, setIcon: shown, forFile: &*path, options: 0usize] };
            if self.reregisters {
                if done.as_bool() {
                    ardia_telemetry::counts::count("app_icon_alert_helper_writes");
                    if !reregister(&self.path) {
                        ardia_telemetry::counts::count("app_icon_alert_helper_refresh_failures");
                    }
                } else {
                    ardia_telemetry::counts::count("app_icon_alert_helper_write_failures");
                }
            }
            done.as_bool()
        }
    }

    fn writer() -> Option<&'static Arc<BundleIconWriter>> {
        static WRITER: OnceLock<Option<Arc<BundleIconWriter>>> = OnceLock::new();
        WRITER
            .get_or_init(|| {
                bundle_path().map(|path| {
                    BundleIconWriter::new(Arc::new(BundleDisk {
                        path,
                        written_key: WRITTEN_KEY.to_owned(),
                        reregisters: false,
                    }))
                })
            })
            .as_ref()
    }

    fn helper_writers() -> &'static [Arc<BundleIconWriter>] {
        static WRITERS: OnceLock<Vec<Arc<BundleIconWriter>>> = OnceLock::new();
        WRITERS.get_or_init(|| {
            bundle_path()
                .map(|app| crate::bundle_icon::alert_helpers(&app))
                .unwrap_or_default()
                .into_iter()
                .map(|path| {
                    BundleIconWriter::new(Arc::new(BundleDisk {
                        written_key: crate::bundle_icon::helper_written_key(&path),
                        path,
                        reregisters: true,
                    }))
                })
                .collect()
        })
    }

    static LAUNCHED_WITH_CUSTOM_ICON: AtomicBool = AtomicBool::new(false);

    pub const ICON_THEME_KEY: &str = "AppleIconAppearanceTheme";

    pub static ICON_STYLE_CHANGES: AtomicU64 = AtomicU64::new(0);

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "ArdiaGpuiIconStyleWatcher"]
        pub struct IconStyleWatcher;

        impl IconStyleWatcher {
            #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
            fn observe(
                &self,
                _key: Option<&NSString>,
                _object: Option<&AnyObject>,
                _change: Option<&AnyObject>,
                _context: *mut c_void,
            ) {
                ICON_STYLE_CHANGES.fetch_add(1, Ordering::Relaxed);
                unsafe {
                    let _: () = msg_send![
                        self,
                        performSelectorOnMainThread: sel!(ardiaIconStyleChanged),
                        withObject: None::<&AnyObject>,
                        waitUntilDone: false
                    ];
                }
            }

            #[unsafe(method(ardiaIconStyleChanged))]
            fn changed(&self) {
                super::restyle();
            }
        }
    );

    pub fn observe_icon_style(defaults: &AnyObject) -> Option<Retained<IconStyleWatcher>> {
        let watcher: Option<Retained<IconStyleWatcher>> =
            unsafe { msg_send![IconStyleWatcher::alloc(), init] };
        let watcher = watcher?;
        let key = NSString::from_str(ICON_THEME_KEY);
        let _: () = unsafe {
            msg_send![defaults, addObserver: &*watcher, forKeyPath: &*key, options: 0usize, context: std::ptr::null_mut::<c_void>()]
        };
        Some(watcher)
    }

    pub fn watch_icon_style() {
        static WATCHING: AtomicBool = AtomicBool::new(false);
        if WATCHING.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(defaults) = defaults() else {
            return;
        };
        if let Some(watcher) = observe_icon_style(&defaults) {
            std::mem::forget(watcher);
        }
    }

    pub fn note_launch() {
        if let Some(path) = bundle_path() {
            LAUNCHED_WITH_CUSTOM_ICON.store(
                crate::bundle_icon::has_custom_icon(&path),
                Ordering::Relaxed,
            );
        }
    }

    pub fn apply(id: &str, chosen: bool) {
        if id == "default" {
            let restored = LAUNCHED_WITH_CUSTOM_ICON
                .load(Ordering::Relaxed)
                .then(resource_icon)
                .flatten();
            set_app_icon(restored.as_deref());
        } else {
            set_app_icon(image_of(id).as_deref());
        }
        if let Some(writer) = writer() {
            writer.sync(id, chosen);
        }
        for helper in helper_writers() {
            helper.sync(id, chosen);
        }
    }

    pub fn announce(id: &str) {
        let Some(bundle_id) = info_string("CFBundleIdentifier") else {
            return;
        };
        let center: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(NSDistributedNotificationCenter), defaultCenter] };
        let Some(center) = center else {
            return;
        };
        let name = NSString::from_str(&format!("{bundle_id}.AppIconChanged"));
        let key = NSString::from_str("icon");
        let value = NSString::from_str(id);
        let info: Retained<AnyObject> = unsafe {
            msg_send![class!(NSDictionary), dictionaryWithObject: &*value, forKey: &*key]
        };
        let _: () = unsafe {
            msg_send![&*center, postNotificationName: &*name, object: std::ptr::null::<AnyObject>(), userInfo: &*info, deliverImmediately: Bool::YES]
        };
    }

    pub fn on_bundle(shown: &str) -> Option<&'static str> {
        writer().map(|writer| writer.state_now(shown))
    }

    pub fn bundle_icon_png() -> Option<Vec<u8>> {
        let bundle: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(NSBundle), mainBundle] };
        let bundle = bundle?;
        let path: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundlePath] };
        let path = path?;
        let workspace: Retained<AnyObject> =
            unsafe { msg_send![class!(NSWorkspace), sharedWorkspace] };
        let icon: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*workspace, iconForFile: &*path] };
        let icon = icon?;
        rasterize(&icon, PREVIEW_PIXELS)
    }

    fn rasterize(image: &AnyObject, pixels: isize) -> Option<Vec<u8>> {
        let space = NSString::from_str("NSDeviceRGBColorSpace");
        let allocated: *mut AnyObject = unsafe { msg_send![class!(NSBitmapImageRep), alloc] };
        let rep: *mut AnyObject = unsafe {
            msg_send![
                allocated,
                initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
                pixelsWide: pixels,
                pixelsHigh: pixels,
                bitsPerSample: 8isize,
                samplesPerPixel: 4isize,
                hasAlpha: Bool::YES,
                isPlanar: Bool::NO,
                colorSpaceName: &*space,
                bytesPerRow: 0isize,
                bitsPerPixel: 0isize
            ]
        };
        let rep = unsafe { Retained::from_raw(rep) }?;
        let context: Option<Retained<AnyObject>> = unsafe {
            msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: &*rep]
        };
        let context = context?;
        let side = pixels as f64;
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side, side));
        unsafe {
            let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
            let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: &*context];
            let _: () = msg_send![image, drawInRect: frame];
            let _: () = msg_send![&*context, flushGraphics];
            let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
        }
        let props: Retained<AnyObject> = unsafe { msg_send![class!(NSDictionary), dictionary] };
        let png: Option<Retained<NSData>> =
            unsafe { msg_send![&*rep, representationUsingType: 4usize, properties: &*props] };
        png.map(|png| png.to_vec())
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    pub fn saved() -> Option<String> {
        None
    }

    pub fn save(_id: &str) {}

    pub fn apply(_id: &str, _chosen: bool) {}

    pub fn note_launch() {}

    pub fn watch_icon_style() {}

    pub fn announce(_id: &str) {}

    pub fn icon_theme() -> Option<String> {
        None
    }

    pub fn bundle_icon_name() -> Option<String> {
        None
    }

    pub fn on_bundle(_shown: &str) -> Option<&'static str> {
        None
    }

    pub fn bundle_icon_png() -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_match_the_old_list_and_unknown_ids_fall_back() {
        let ids: Vec<&str> = VARIANTS.iter().map(|variant| variant.id).collect();
        assert_eq!(ids.len(), 15);
        assert_eq!(ids[0], "default");
        assert_eq!(ids[14], "classic");
        assert_eq!(VARIANTS.iter().filter(|variant| variant.flat).count(), 7);
        assert!(VARIANTS.iter().skip(1).all(|variant| {
            variant
                .artwork
                .is_some_and(|art| art.starts_with(b"\x89PNG"))
        }));
        assert_eq!(checked(Some("plum")), "plum");
        assert_eq!(checked(Some("classic")), "classic");
        assert_eq!(checked(Some("nope")), "default");
        assert_eq!(checked(None), "default");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_change_to_the_icon_style_reaches_the_watcher() {
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;
        use std::sync::atomic::Ordering;
        let suite = NSString::from_str(&format!("dev.ardia.w130.iconstyle.{}", std::process::id()));
        let alloc: objc2::rc::Allocated<AnyObject> =
            unsafe { msg_send![class!(NSUserDefaults), alloc] };
        let defaults: Retained<AnyObject> = unsafe { msg_send![alloc, initWithSuiteName: &*suite] };
        let watcher = platform::observe_icon_style(&defaults).expect("a watcher");
        let before = platform::ICON_STYLE_CHANGES.load(Ordering::Relaxed);
        let key = NSString::from_str(platform::ICON_THEME_KEY);
        let tinted = NSString::from_str("TintedDark");
        let _: () = unsafe { msg_send![&*defaults, setObject: &*tinted, forKey: &*key] };
        let after = platform::ICON_STYLE_CHANGES.load(Ordering::Relaxed);
        let _: () = unsafe { msg_send![&*defaults, removeObserver: &*watcher, forKeyPath: &*key] };
        let _: () = unsafe { msg_send![&*defaults, removeObjectForKey: &*key] };
        let _: () = unsafe { msg_send![&*defaults, removePersistentDomainForName: &*suite] };
        assert!(
            after > before,
            "switching to Tinted reaches the watcher at once"
        );
    }

    #[test]
    fn tinted_clear_and_dev_builds_show_the_default_icon() {
        assert_eq!(shown_for("plum", None, None), "plum");
        assert_eq!(shown_for("plum", Some("TintedDark"), None), "default");
        assert_eq!(shown_for("plum", Some("ClearLight"), None), "default");
        assert_eq!(shown_for("plum", Some("RegularDark"), None), "plum");
        assert_eq!(shown_for("plum", None, Some(DEV_BUNDLE_ICON)), "default");
    }
}
