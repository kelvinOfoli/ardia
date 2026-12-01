use ardia_state::Action;
use ardia_state::model::TabPin;
use gpui::AppContext as _;
use gpui::TestAppContext;

use crate::UiHost;
use crate::media::session::{MediaAction, NowPlaying};
use crate::mock::HostCall;
use crate::tests::support::Browser;

fn playing() -> NowPlaying {
    NowPlaying::sanitized(&serde_json::json!({
        "title": "A Song",
        "artist": "A Band",
        "playbackState": "playing",
        "position": 30.0,
        "duration": 240.0,
        "playbackRate": 1.0,
        "timestamp": crate::media::mini_player::now_ms(),
        "actions": ["play", "pause"],
        "controllable": true,
    }))
    .expect("a report")
}

#[gpui::test]
fn leaving_a_playing_tab_shows_the_sidebar_player_and_going_back_ends_it(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let first = browser.active();
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser.act(cx, Action::ActivateTab { tab: music.clone() });
    browser
        .host
        .set_now_playing(&music, Some(playing()), crate::media::mini_player::now_ms());
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "sidebar-player").is_none(),
        "no player for the shown tab"
    );

    browser.act(cx, Action::ActivateTab { tab: first });
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "sidebar-player").is_some(),
        "the hidden playing tab gets a player"
    );

    browser.click(cx, "sidebar-player-row");
    assert_eq!(browser.active(), music, "the row goes back to the tab");
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "sidebar-player").is_none(),
        "going back ends the player"
    );
    assert!(
        !browser
            .host
            .calls()
            .iter()
            .any(|call| matches!(call, HostCall::MediaAction { .. })),
        "going back never touches playback"
    );
}

#[gpui::test]
fn dismissing_the_player_hides_it_without_pausing(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let first = browser.active();
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser.act(cx, Action::ActivateTab { tab: music.clone() });
    browser
        .host
        .set_now_playing(&music, Some(playing()), crate::media::mini_player::now_ms());
    browser.act(cx, Action::ActivateTab { tab: first });
    browser.redraw(cx);
    assert!(browser.bounds(cx, "sidebar-player").is_some());

    browser.host.dismiss_player(music.clone());
    browser.redraw(cx);
    assert!(browser.bounds(cx, "sidebar-player").is_none());
    assert!(
        browser
            .host
            .media_session(&music)
            .is_some_and(|s| s.now.is_playing())
    );
    assert!(
        !browser
            .host
            .calls()
            .iter()
            .any(|call| matches!(call, HostCall::MediaAction { .. })),
        "dismissing never pauses"
    );
}

#[gpui::test]
fn a_tab_left_paused_gets_no_player(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let first = browser.active();
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser.act(cx, Action::ActivateTab { tab: music.clone() });
    let now = crate::media::mini_player::now_ms();
    browser.host.set_now_playing(&music, Some(playing()), now);
    let mut paused = playing();
    paused.playback = crate::media::session::Playback::Paused;
    browser.host.set_now_playing(&music, Some(paused), now);
    browser.act(cx, Action::ActivateTab { tab: first });
    browser.redraw(cx);
    assert!(browser.bounds(cx, "sidebar-player").is_none());
}

fn ready(state: &str, controllable: bool) -> NowPlaying {
    NowPlaying::sanitized(&serde_json::json!({
        "title": "Preloaded clip",
        "playbackState": state,
        "position": 0.0,
        "duration": 138.0,
        "playbackRate": 1.0,
        "timestamp": crate::media::mini_player::now_ms(),
        "actions": ["play", "pause"],
        "controllable": controllable,
    }))
    .expect("a report")
}

#[gpui::test]
fn a_pinned_tabs_hover_card_shows_the_player_only_once_its_media_has_played(
    cx: &mut TestAppContext,
) {
    let browser = Browser::open(cx);
    let clip = browser.new_tab(cx, "https://video.example.com/clip");
    browser.act(
        cx,
        Action::SetPin {
            tab: clip.clone(),
            pin: Some(TabPin::TILE),
        },
    );
    let now = crate::media::mini_player::now_ms();
    browser
        .host
        .set_now_playing(&clip, Some(ready("paused", true)), now);
    assert!(
        !browser.host.shows_mini_player(&clip),
        "a preloaded clip is no player"
    );
    assert!(browser.host.hover_player_waits_for_playback(&clip));
    browser
        .host
        .set_now_playing(&clip, Some(ready("playing", true)), now + 1.0);
    assert!(browser.host.shows_mini_player(&clip));
    assert!(!browser.host.hover_player_waits_for_playback(&clip));
    browser
        .host
        .set_now_playing(&clip, Some(ready("paused", true)), now + 2.0);
    assert!(
        browser.host.shows_mini_player(&clip),
        "paused after playing keeps its controls"
    );
    browser.host.set_now_playing(&clip, None, now + 3.0);
    browser
        .host
        .set_now_playing(&clip, Some(ready("playing", false)), now + 4.0);
    browser
        .host
        .set_now_playing(&clip, Some(ready("paused", true)), now + 5.0);
    assert!(
        !browser.host.shows_mini_player(&clip),
        "a sound that was never controllable is no playback"
    );
    browser.act(
        cx,
        Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("sidebarMediaControls", false),
            from_sync: false,
        },
    );
    assert!(!browser.host.hover_player_waits_for_playback(&clip));
}

#[gpui::test]
fn only_pinned_tabs_with_media_controls_get_the_mini_player(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser
        .host
        .set_now_playing(&music, Some(playing()), crate::media::mini_player::now_ms());
    assert!(!browser.host.shows_mini_player(&music));
    browser.act(
        cx,
        Action::SetPin {
            tab: music.clone(),
            pin: Some(TabPin::TILE),
        },
    );
    assert!(browser.host.shows_mini_player(&music));
    browser
        .host
        .media_action(music.clone(), MediaAction::Toggle);
    assert!(browser.host.calls().contains(&HostCall::MediaAction {
        tab: music,
        action: MediaAction::Toggle,
    }));
}

fn display_request() -> crate::media::share::DisplayRequest {
    crate::media::share::DisplayRequest {
        id: "req-1".into(),
        origin: "https://meet.example".into(),
        frame_origin: "https://meet.example".into(),
        audio: Some(crate::media::share::AudioOffer {
            tab: true,
            screen: false,
            window: None,
        }),
        controller: false,
    }
}

#[gpui::test]
fn a_page_asking_to_share_shows_the_picker_and_cancel_refuses(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.active();
    browser.host.set_display_request(&tab, display_request());
    browser.redraw(cx);
    assert!(browser.bounds(cx, "share-picker").is_some());
    browser.click(cx, "share-cancel");
    assert!(browser.host.calls().contains(&HostCall::AnswerDisplay {
        tab,
        source: None,
        audio: false,
    }));
    browser.redraw(cx);
    assert!(browser.bounds(cx, "share-picker").is_none());
}

#[gpui::test]
fn a_shared_tab_shows_the_share_bar_until_dismissed(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.active();
    let capturer = browser.new_tab(cx, "https://meet.example/room");
    browser.act(cx, Action::ActivateTab { tab: tab.clone() });
    browser.host.set_share_bar(
        &tab,
        &capturer,
        crate::media::share::TabShare {
            captured: tab.clone(),
            origin: "https://meet.example".into(),
            dismissed: Default::default(),
        },
    );
    for _ in 0..3 {
        browser.redraw(cx);
    }
    assert!(browser.bounds(cx, "share-bar").is_some());
    browser.host.dismiss_share_bar(capturer, tab);
    browser.redraw(cx);
    std::thread::sleep(std::time::Duration::from_millis(200));
    browser.redraw(cx);
    assert!(browser.bounds(cx, "share-bar").is_none());
}

#[gpui::test]
fn escape_refuses_the_share_request(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.active();
    browser.host.set_display_request(&tab, display_request());
    browser.redraw(cx);
    assert!(browser.bounds(cx, "share-picker").is_some());
    browser.keys(cx, "escape");
    assert!(browser.host.calls().contains(&HostCall::AnswerDisplay {
        tab,
        source: None,
        audio: false,
    }));
}

#[gpui::test]
fn enter_shares_this_tab_which_is_picked_first(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.active();
    browser.act(
        cx,
        Action::UpdatePage {
            tab: tab.clone(),
            update: ardia_state::PageUpdate {
                url: Some("https://example.com/docs/start".into()),
                ..Default::default()
            },
        },
    );
    browser.host.set_display_request(&tab, display_request());
    browser.redraw(cx);
    browser.keys(cx, "enter");
    assert!(
        browser
            .host
            .calls()
            .iter()
            .any(|call| matches!(call, HostCall::ShareTabWith { shared, .. } if *shared == tab))
    );
}

#[gpui::test]
fn a_webkit_page_asking_to_share_is_offered_no_tabs(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let tab = browser.active();
    browser.act(
        cx,
        Action::UpdatePage {
            tab: tab.clone(),
            update: ardia_state::PageUpdate {
                url: Some("https://example.com/docs/start".into()),
                ..Default::default()
            },
        },
    );
    browser.act(
        cx,
        Action::SetEngine {
            tab: tab.clone(),
            engine: Some(ardia_state::model::PageEngine::Webkit),
        },
    );
    browser.host.set_display_request(&tab, display_request());
    browser.redraw(cx);
    browser.keys(cx, "enter");
    assert!(
        !browser
            .host
            .calls()
            .iter()
            .any(|call| matches!(call, HostCall::ShareTabWith { .. }))
    );
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ardia-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(dir).unwrap()
}

fn drop_paths(cx: &mut TestAppContext, paths: &[std::path::PathBuf]) -> Vec<String> {
    let browser = Browser::open(cx);
    let mut visual = gpui::VisualTestContext::from_window(browser.handle.into(), cx);
    let at = gpui::point(gpui::px(600.), gpui::px(400.));
    let paths = gpui::ExternalPaths(paths.iter().cloned().collect());
    visual.simulate_event(gpui::FileDropEvent::Entered {
        position: at,
        paths,
    });
    visual.simulate_event(gpui::FileDropEvent::Pending { position: at });
    visual.simulate_event(gpui::FileDropEvent::Submit { position: at });
    visual.run_until_parked();
    browser
        .host
        .calls()
        .iter()
        .filter_map(|call| match call {
            HostCall::InstallCrx { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn a_crx_dropped_on_the_window_installs_it(cx: &mut TestAppContext) {
    let crx = scratch_dir("crx-drop").join("blocker.crx");
    std::fs::write(&crx, b"Cr24").unwrap();
    assert_eq!(
        drop_paths(cx, std::slice::from_ref(&crx)),
        vec![crx.to_string_lossy().into_owned()]
    );
}

#[gpui::test]
fn a_drop_installs_nothing_unless_every_file_is_a_crx_on_disk(cx: &mut TestAppContext) {
    let root = scratch_dir("crx-refused");
    let crx = root.join("blocker.crx");
    std::fs::write(&crx, b"Cr24").unwrap();
    let page = root.join("page.html");
    std::fs::write(&page, b"<p>").unwrap();
    let folder = root.join("folder.crx");
    std::fs::create_dir(&folder).unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut refused: Vec<Vec<std::path::PathBuf>> = vec![
        vec![crx, page],
        vec![root.join("missing.crx")],
        vec![folder],
        vec![std::path::PathBuf::from("relative.crx")],
        vec![],
    ];
    #[cfg(unix)]
    let socket = root.join("socket.crx");
    #[cfg(unix)]
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    #[cfg(unix)]
    refused.push(vec![socket]);
    for paths in refused {
        assert!(
            drop_paths(cx, &paths).is_empty(),
            "{paths:?} installed something"
        );
    }
}

#[gpui::test]
fn the_sidebar_players_glass_shadow_is_not_cut_at_the_card(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    gpui::VisualTestContext::from_window(browser.handle.into(), cx)
        .set_composites_liquid_glass(true);
    crate::look::note_liquid_glass_available(true);
    browser.act(
        cx,
        Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("interfaceStyle", "glass"),
            from_sync: false,
        },
    );
    let first = browser.active();
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser.act(cx, Action::ActivateTab { tab: music.clone() });
    browser
        .host
        .set_now_playing(&music, Some(playing()), crate::media::mini_player::now_ms());
    browser.act(cx, Action::ActivateTab { tab: first });
    browser.redraw(cx);
    let card = browser.bounds(cx, "sidebar-player").expect("the player");
    cx.update_window(browser.handle.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let scene = window.rendered_scene();
        let near = |a: f32, b: f32| (a - b).abs() <= 1.0;
        let around: Vec<_> = scene
            .shadows
            .iter()
            .filter(|shadow| {
                !shadow.inset.as_bool()
                    && near(
                        shadow.shape_bounds.origin.x.0 / scale,
                        f32::from(card.origin.x),
                    )
                    && near(
                        shadow.shape_bounds.size.width.0 / scale,
                        f32::from(card.size.width),
                    )
                    && near(
                        shadow.shape_bounds.origin.y.0 / scale,
                        f32::from(card.origin.y),
                    )
            })
            .collect();
        assert!(!around.is_empty(), "the player's glass casts a shadow");
        for shadow in around {
            let mask = shadow.content_mask.bounds;
            let shape = shadow.shape_bounds;
            let ends = |b: gpui::Bounds<gpui::ScaledPixels>| {
                (
                    b.origin.x.0 + b.size.width.0,
                    b.origin.y.0 + b.size.height.0,
                )
            };
            let (mask_right, mask_bottom) = ends(mask);
            let (shape_right, shape_bottom) = ends(shape);
            assert!(
                mask.origin.x.0 < shape.origin.x.0
                    && mask.origin.y.0 < shape.origin.y.0
                    && mask_right > shape_right
                    && mask_bottom > shape_bottom,
                "the shadow is masked to the card itself: mask {mask:?}, card {shape:?}"
            );
        }
    })
    .expect("open");
}

#[gpui::test]
fn the_sidebar_players_close_button_sits_concentric_in_the_cards_corner(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    let first = browser.active();
    let music = browser.new_tab(cx, "https://music.example.com/play");
    browser.act(cx, Action::ActivateTab { tab: music.clone() });
    browser
        .host
        .set_now_playing(&music, Some(playing()), crate::media::mini_player::now_ms());
    browser.act(cx, Action::ActivateTab { tab: first });
    browser.redraw(cx);
    let card = browser.bounds(cx, "sidebar-player").expect("the player");
    let close = browser
        .bounds(cx, "sidebar-player-close")
        .expect("the close button");
    let top = f32::from(close.origin.y - card.origin.y);
    let right = f32::from((card.origin.x + card.size.width) - (close.origin.x + close.size.width));
    let slot = browser
        .bounds(cx, "sidebar-player-close-slot")
        .expect("the close button's slot");
    assert!(
        close.origin.x >= slot.origin.x,
        "the close button stays inside its slot, clear of the title: {close:?} in {slot:?}"
    );
    let want = crate::media::sidebar_player::close_corner_inset();
    assert!(
        (top - want).abs() < 0.5 && (right - want).abs() < 0.5,
        "close button insets: top {top}, right {right}, want {want} on both"
    );
}
