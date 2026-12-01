use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ardia_engine::{BrowserEngine, EngineTabId};
use ardia_state::{BrowserState, TabId};
use ardia_ui::host_data::HostTopics;
use base64::Engine as _;
use gpui::RenderImage;
use serde_json::{Value, json};

use crate::coordinator::AppCoordinator;

pub const KEEP: usize = 40;
pub const PICTURE_SCALE: f64 = 0.25;
pub const PICTURE_QUALITY: u8 = 70;
const CAPTURE_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct TabPictures {
    pictures: HashMap<TabId, (u64, Arc<RenderImage>)>,
    taken: u64,
    asked: HashMap<TabId, u64>,
    asks: u64,
}

impl TabPictures {
    pub fn ask(&mut self, tab: &TabId) -> u64 {
        self.asks += 1;
        self.asked.insert(tab.clone(), self.asks);
        self.asks
    }

    pub fn is_latest_ask(&self, tab: &TabId, ask: u64) -> bool {
        self.asked.get(tab) == Some(&ask)
    }

    pub fn get(&self, tab: &TabId) -> Option<Arc<RenderImage>> {
        self.pictures
            .get(tab)
            .map(|(_, picture)| Arc::clone(picture))
    }

    pub fn keep(&mut self, tab: TabId, picture: Arc<RenderImage>) {
        self.taken += 1;
        self.pictures.insert(tab, (self.taken, picture));
        while self.pictures.len() > KEEP {
            let oldest = self
                .pictures
                .iter()
                .min_by_key(|(_, (taken, _))| *taken)
                .map(|(tab, _)| tab.clone());
            match oldest {
                Some(tab) => self.pictures.remove(&tab),
                None => break,
            };
        }
    }

    pub fn forget_closed(&mut self, state: &BrowserState) -> bool {
        let before = self.pictures.len();
        self.pictures
            .retain(|tab, _| state.tab(tab.as_str()).is_some());
        self.asked
            .retain(|tab, _| state.tab(tab.as_str()).is_some());
        self.pictures.len() != before
    }

    pub fn len(&self) -> usize {
        self.pictures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pictures.is_empty()
    }
}

pub fn may_picture(state: &BrowserState, tab: &TabId) -> bool {
    let Some(tab) = state.tab(tab.as_str()) else {
        return false;
    };
    if tab.profile_id.is_incognito() || tab.url.is_empty() {
        return false;
    }
    state
        .window(tab.window_id.as_str())
        .is_some_and(|window| window.kind != ardia_state::windows::WindowKind::Incognito)
}

pub fn clip_of(metrics: &Value) -> Option<Value> {
    let viewport = metrics
        .get("cssVisualViewport")
        .or_else(|| metrics.get("cssLayoutViewport"))?;
    let width = viewport.get("clientWidth")?.as_f64()?;
    let height = viewport.get("clientHeight")?.as_f64()?;
    let offset = |key: &str| viewport.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let (x, y) = (offset("pageX"), offset("pageY"));
    (width >= 1.0 && height >= 1.0).then(
        || json!({ "x": x, "y": y, "width": width, "height": height, "scale": PICTURE_SCALE }),
    )
}

pub fn picture_bytes(reply: &Value) -> Option<Vec<u8>> {
    let data = reply.get("data")?.as_str()?;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()
        .filter(|bytes| !bytes.is_empty())
}

pub fn picture_from_bytes(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    if image.width() == 0 || image.height() == 0 {
        return None;
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(
        ardia_ui::content::drag_card::bgra_from_rgba(image),
    )])))
}

pub fn picture_from_reply(reply: &Value) -> Option<Arc<RenderImage>> {
    picture_from_bytes(&picture_bytes(reply)?)
}

async fn capture(engine: Arc<dyn BrowserEngine>, tab: EngineTabId) -> Option<Vec<u8>> {
    let metrics = engine
        .devtools_call(tab, "Page.getLayoutMetrics", None, CAPTURE_DEADLINE)
        .await
        .ok()?;
    let clip = clip_of(&metrics)?;
    let reply = engine
        .devtools_call(
            tab,
            "Page.captureScreenshot",
            Some(json!({
                "format": "jpeg",
                "quality": PICTURE_QUALITY,
                "clip": clip,
                "captureBeyondViewport": false,
            })),
            CAPTURE_DEADLINE,
        )
        .await;
    match reply {
        Ok(answer) => picture_bytes(&answer),
        Err(problem) => {
            log::debug!("the tab's switcher picture wasn't taken: {problem}");
            None
        }
    }
}

impl AppCoordinator {
    pub(crate) fn remember_picture(&self, tab: &TabId) {
        let state = self.store.snapshot();
        if !may_picture(&state, tab) {
            return;
        }
        let Some((engine, engine_tab)) = self.engine().zip(self.engine_tab(tab)) else {
            return;
        };
        let ask = self.bridge.lock().tab_pictures.ask(tab);
        let me = self.weak();
        let tab = tab.clone();
        self.spawn(async move {
            let Some(bytes) = capture(engine, engine_tab).await else {
                return;
            };
            let decoded = crate::counted::thread_under(
                "ardia-tab-picture",
                crate::counted::token(),
                move || {
                    let Some(picture) = picture_from_bytes(&bytes) else {
                        return;
                    };
                    if let Some(me) = me.upgrade() {
                        me.post(move |me| me.switcher_picture_taken(tab, ask, picture));
                    }
                },
            );
            if let Err(problem) = decoded {
                log::debug!("the tab picture's decoder didn't start: {problem}");
            }
        });
    }

    fn switcher_picture_taken(&self, tab: TabId, ask: u64, picture: Arc<RenderImage>) {
        let state = self.store.snapshot();
        {
            let mut bridge = self.bridge.lock();
            bridge.tab_pictures.forget_closed(&state);
            if !may_picture(&state, &tab) || !bridge.tab_pictures.is_latest_ask(&tab, ask) {
                return;
            }
            bridge.tab_pictures.keep(tab, picture);
        }
        self.signal.emit(HostTopics::PICTURES);
    }

    pub(crate) fn picture_of(&self, tab: &TabId) -> Option<Arc<RenderImage>> {
        self.bridge.lock().tab_pictures.get(tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Arc<RenderImage> {
        Arc::new(RenderImage::new([image::Frame::new(
            image::RgbaImage::new(2, 2),
        )]))
    }

    #[test]
    fn the_last_forty_pictures_are_kept() {
        let mut pictures = TabPictures::default();
        for n in 0..45 {
            pictures.keep(TabId::new(format!("t{n}")), picture());
        }
        assert_eq!(pictures.len(), KEEP);
        assert!(pictures.get(&TabId::new("t0")).is_none());
        assert!(pictures.get(&TabId::new("t44")).is_some());
        pictures.keep(TabId::new("t5"), picture());
        pictures.keep(TabId::new("t45"), picture());
        assert!(
            pictures.get(&TabId::new("t5")).is_some(),
            "a retaken picture is fresh again"
        );
        assert!(pictures.get(&TabId::new("t6")).is_none());
    }

    #[test]
    fn only_the_latest_request_for_a_tab_may_land() {
        let mut pictures = TabPictures::default();
        let tab = TabId::new("t");
        let settle = pictures.ask(&tab);
        let opening = pictures.ask(&tab);
        assert!(
            !pictures.is_latest_ask(&tab, settle),
            "an older reply is dropped"
        );
        assert!(pictures.is_latest_ask(&tab, opening));
        assert!(!pictures.is_latest_ask(&TabId::new("other"), opening));
    }

    #[test]
    fn the_capture_covers_the_visible_page_at_a_quarter_scale() {
        let clip =
            clip_of(&json!({"cssVisualViewport": {"clientWidth": 1200.0, "clientHeight": 800.0}}))
                .expect("a clip");
        assert_eq!(clip["width"], 1200.0);
        assert_eq!(clip["height"], 800.0);
        assert_eq!(clip["scale"], PICTURE_SCALE);
        assert_eq!(clip["x"], 0.0);
        let scrolled = clip_of(&json!({"cssVisualViewport": {
            "clientWidth": 1200.0, "clientHeight": 800.0, "pageX": 40.0, "pageY": 2400.0
        }}))
        .expect("a clip");
        assert_eq!(
            scrolled["x"], 40.0,
            "a scrolled page is taken where it is scrolled to"
        );
        assert_eq!(scrolled["y"], 2400.0);
        assert!(
            clip_of(&json!({"cssVisualViewport": {"clientWidth": 0.0, "clientHeight": 800.0}}))
                .is_none()
        );
        assert!(clip_of(&json!({})).is_none());
    }

    #[test]
    fn a_jpeg_reply_becomes_a_picture() {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([10, 20, 30, 255]),
        ))
        .to_rgb8()
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .expect("jpeg");
        let reply = json!({"data": base64::engine::general_purpose::STANDARD.encode(&bytes)});
        let shown = picture_from_reply(&reply).expect("a picture");
        assert_eq!(shown.size(0).width.0, 4);
        assert!(picture_from_reply(&json!({"data": ""})).is_none());
        assert!(picture_from_reply(&json!({})).is_none());
    }
}
