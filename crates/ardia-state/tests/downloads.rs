mod common;

use ardia_state::actions::Action;
use ardia_state::downloads::{Download, download_visible_in};
use ardia_state::windows::WindowKind;
use ardia_state::{ProfileId, WindowId};
use common::World;
use serde_json::json;

fn download(
    id: &str,
    profile: Option<&str>,
    off_the_record: Option<bool>,
    state: &str,
) -> Download {
    serde_json::from_value(json!({
        "id": id,
        "url": format!("https://dl.example/{id}"),
        "filename": id,
        "path": format!("/tmp/{id}"),
        "state": state,
        "received": 0,
        "total": 1,
        "profile": profile,
        "offTheRecord": off_the_record,
    }))
    .unwrap()
}

fn upsert(w: &mut World, d: Download) -> ardia_state::actions::Outcome {
    w.act(Action::UpsertDownload {
        download: Box::new(d),
    })
}

fn open(w: &mut World, kind: WindowKind, profile: &ProfileId) -> WindowId {
    w.act(Action::OpenWindow {
        kind,
        profile: Some(profile.clone()),
        url: None,
        frame: None,
    })
    .window
    .unwrap()
}

fn ids(w: &World, window: &WindowId) -> Vec<String> {
    let mut out: Vec<String> = w
        .state
        .downloads
        .items()
        .iter()
        .filter(|d| download_visible_in(&w.state, d, window))
        .map(|d| d.id.to_string())
        .collect();
    out.sort();
    out
}

fn two_profiles() -> (World, ProfileId, WindowId, WindowId) {
    let mut w = World::new();
    let work = w
        .act(Action::CreateProfile {
            name: "Work".into(),
            color: None,
            icon: None,
        })
        .profile
        .unwrap();
    let personal = w.default_profile();
    let a = open(&mut w, WindowKind::Main, &personal);
    let b = open(&mut w, WindowKind::Main, &work);
    (w, work, a, b)
}

#[test]
fn a_private_sessions_downloads_go_with_its_last_window_and_late_events_stay_out() {
    let (mut w, work, a, b) = two_profiles();
    let personal = w.default_profile();
    let p2 = open(&mut w, WindowKind::Incognito, &work);
    let p2b = open(&mut w, WindowKind::Incognito, &work);
    let p1 = open(&mut w, WindowKind::Incognito, &personal);
    let engine_work = w.state.engine_profile(&work);
    upsert(
        &mut w,
        download("private2", Some(&engine_work), Some(true), "downloading"),
    );
    upsert(
        &mut w,
        download("private1", Some(""), Some(true), "finished"),
    );
    upsert(
        &mut w,
        download("regular2", Some(&engine_work), Some(false), "finished"),
    );
    assert_eq!(ids(&w, &p2), ["private2"]);
    assert_eq!(ids(&w, &p2b), ["private2"]);
    assert_eq!(ids(&w, &p1), ["private1"]);
    assert!(ids(&w, &a).is_empty());
    assert_eq!(ids(&w, &b), ["regular2"]);
    let out = w.act(Action::CloseWindow { window: p2 });
    assert!(out.ended_downloads.is_empty());
    assert_eq!(ids(&w, &p2b), ["private2"]);
    let out = w.act(Action::CloseWindow { window: p2b });
    assert_eq!(
        out.ended_downloads
            .iter()
            .map(|d| d.id.to_string())
            .collect::<Vec<_>>(),
        ["private2"],
        "the running download of the ended session is cancelled"
    );
    assert!(w.state.downloads.get("private2").is_none());
    assert_eq!(ids(&w, &p1), ["private1"]);
    upsert(
        &mut w,
        download("private2", Some(&engine_work), Some(true), "cancelled"),
    );
    upsert(
        &mut w,
        download("unseen", Some(&engine_work), Some(true), "downloading"),
    );
    let next = open(&mut w, WindowKind::Incognito, &work);
    upsert(
        &mut w,
        download("private2", Some(&engine_work), Some(true), "cancelled"),
    );
    upsert(
        &mut w,
        download("unseen", Some(&engine_work), Some(true), "downloading"),
    );
    assert!(
        ids(&w, &next).is_empty(),
        "late events of an ended session stay out"
    );
}

#[test]
fn clearing_downloads_in_one_window_keeps_other_profiles_finished_ones() {
    let (mut w, work, a, b) = two_profiles();
    let engine_work = w.state.engine_profile(&work);
    upsert(&mut w, download("mine", Some(""), None, "finished"));
    upsert(&mut w, download("running", Some(""), None, "downloading"));
    upsert(
        &mut w,
        download("theirs", Some(&engine_work), None, "finished"),
    );
    w.act(Action::ClearDownloads {
        window: Some(a.clone()),
    });
    assert_eq!(ids(&w, &a), ["running"]);
    assert_eq!(
        ids(&w, &b),
        ["theirs"],
        "another profile's list is untouched"
    );
    w.act(Action::ClearDownloads { window: None });
    assert!(ids(&w, &b).is_empty());
}

#[test]
fn a_cleared_private_download_stays_out_of_the_next_private_session() {
    let (mut w, work, _a, _b) = two_profiles();
    let engine_work = w.state.engine_profile(&work);
    let private = open(&mut w, WindowKind::Incognito, &work);
    upsert(
        &mut w,
        download("done", Some(&engine_work), Some(true), "finished"),
    );
    upsert(
        &mut w,
        download("gone", Some(&engine_work), Some(true), "finished"),
    );
    w.act(Action::ClearDownloads {
        window: Some(private.clone()),
    });
    w.act(Action::RemoveDownload { id: "gone".into() });
    w.act(Action::CloseWindow { window: private });
    let next = open(&mut w, WindowKind::Incognito, &work);
    upsert(
        &mut w,
        download("done", Some(&engine_work), Some(true), "finished"),
    );
    upsert(
        &mut w,
        download("gone", Some(&engine_work), Some(true), "finished"),
    );
    assert!(
        ids(&w, &next).is_empty(),
        "a replayed update doesn't bring a cleared private download back"
    );
}

#[test]
fn downloads_the_engine_reports_by_profile_folder_show_in_that_profiles_windows() {
    let (mut w, work, a, b) = two_profiles();
    let personal = w.default_profile();
    let private_personal = open(&mut w, WindowKind::Incognito, &personal);
    let private_work = open(&mut w, WindowKind::Incognito, &work);
    let data = "/Users/me/Library/Application Support/com.ardia.browser/Chromium";
    let default_folder = format!("{data}/Default");
    let work_folder = format!("{data}/Profile {}", w.state.engine_profile(&work));
    upsert(
        &mut w,
        download("mine", Some(&default_folder), Some(false), "finished"),
    );
    upsert(
        &mut w,
        download("theirs", Some(&work_folder), Some(false), "finished"),
    );
    let out = upsert(
        &mut w,
        download("hidden", Some(&default_folder), Some(true), "downloading"),
    );
    assert!(
        out.ended_downloads.is_empty(),
        "a private download whose private window is open keeps running"
    );
    upsert(
        &mut w,
        download("hidden-work", Some(&work_folder), Some(true), "finished"),
    );
    assert_eq!(ids(&w, &a), ["mine"]);
    assert_eq!(ids(&w, &b), ["theirs"]);
    assert_eq!(ids(&w, &private_personal), ["hidden"]);
    assert_eq!(ids(&w, &private_work), ["hidden-work"]);
}

#[test]
fn a_profile_folder_names_the_engine_profile_the_old_app_did() {
    use ardia_state::downloads::engine_profile_of_folder;
    assert_eq!(engine_profile_of_folder("/data/Chromium/Default"), "");
    assert_eq!(engine_profile_of_folder("/data/Chromium/Default/"), "");
    assert_eq!(
        engine_profile_of_folder("/data/Chromium/Profile p-7"),
        "p-7"
    );
    assert_eq!(engine_profile_of_folder("/mock/work"), "work");
    assert_eq!(engine_profile_of_folder(""), "");
    assert_eq!(engine_profile_of_folder("p-7"), "p-7");
}
