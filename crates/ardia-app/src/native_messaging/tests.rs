use std::os::unix::fs::PermissionsExt;

use super::*;

struct Scratch {
    _root: tempfile::TempDir,
    data: PathBuf,
    apps: PathBuf,
    places: Places,
}

fn helper(apps: &Path, app: &str) -> String {
    apps.join(format!("{app}.app/Contents/MacOS/helper"))
        .to_string_lossy()
        .into_owned()
}

fn scratch() -> Scratch {
    let root = tempfile::tempdir().expect("dir");
    let data = root.path().join("Chromium");
    let apps = root.path().join("Applications");
    let system_dir = root.path().join("system");
    std::fs::create_dir_all(&system_dir).expect("system");
    let places = Places {
        system_dir,
        known: vec![
            known("com.vault.one", "One", &helper(&apps, "One"), &["aaaa"]),
            known(
                "com.vault.two",
                "Two",
                &helper(&apps, "Two"),
                &["bbbb", "cccc"],
            ),
        ],
        system_registered: vec!["com.apple.passwordmanager".into()],
    };
    Scratch {
        _root: root,
        data,
        apps,
        places,
    }
}

fn install(path: &str, mode: u32) {
    let path = Path::new(path);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("app");
    std::fs::write(path, "#!/bin/sh\n").expect("helper");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
}

fn manifest(s: &Scratch, name: &str) -> Option<Value> {
    std::fs::read(hosts_dir(&s.data).join(format!("{name}.json")))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn managed(s: &Scratch) -> Value {
    std::fs::read(hosts_dir(&s.data).join(MANAGED_LIST))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

#[test]
fn an_installed_app_gets_its_host_registered_and_loses_it_when_it_goes() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(
        probe,
        Probe {
            found: 1,
            registered: 1,
            ..Probe::default()
        }
    );
    let written = manifest(&s, "com.vault.one").expect("registered");
    assert_eq!(written, built_in_manifest(&s.places.known[0]));
    assert_eq!(
        written["allowed_origins"],
        json!(["chrome-extension://aaaa/"])
    );
    assert_eq!(managed(&s), json!(["com.vault.one"]));
    assert_eq!(manifest(&s, "com.vault.two"), None);

    let path = hosts_dir(&s.data).join("com.vault.one.json");
    let before = std::fs::metadata(&path).expect("meta");
    sync_hosts(&s.data, &s.places);
    let after = std::fs::metadata(&path).expect("meta");
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&before),
        std::os::unix::fs::MetadataExt::ino(&after),
        "an unchanged manifest isn't rewritten"
    );

    std::fs::remove_dir_all(s.apps.join("One.app")).expect("uninstall");
    assert_eq!(sync_hosts(&s.data, &s.places), Probe::default());
    assert_eq!(
        manifest(&s, "com.vault.one"),
        None,
        "ours goes with the app"
    );
    assert_eq!(managed(&s), json!([]));
}

#[test]
fn adguards_host_is_registered_as_adguard_writes_it_for_the_browsers_it_knows() {
    let adguard_writes = json!({
        "name": "com.adguard.browser_extension_host.nm",
        "description": "AdGuard Native message connector",
        "path": "/Applications/Adguard.app/Contents/MacOS/adguard-nm",
        "type": "stdio",
        "allowed_origins": [
            "chrome-extension://fbohpolgemkbfphodcfgnpjcmedcjhpn/",
            "chrome-extension://hhaeiccdiaojoofohjiennalnphobkaf/",
            "chrome-extension://mkphddcgnalfkgjbklbepofehokofiek/",
            "chrome-extension://lcelghcpbepaoamjahfegdgocagfgpdi/",
            "chrome-extension://calilkfbhgibagenlbchfbiafnacldki/",
        ],
    });
    let adguard = known_hosts()
        .into_iter()
        .find(|host| host.name == "com.adguard.browser_extension_host.nm")
        .expect("AdGuard's host is a known host");
    assert_eq!(built_in_manifest(&adguard), adguard_writes);

    let s = scratch();
    let installed = KnownHost {
        path: helper(&s.apps, "Adguard"),
        ..adguard
    };
    install(&installed.path, 0o755);
    let places = Places {
        known: vec![installed.clone()],
        ..s.places.clone()
    };
    sync_hosts(&s.data, &places);
    assert_eq!(
        manifest(&s, "com.adguard.browser_extension_host.nm"),
        Some(built_in_manifest(&installed))
    );
    assert_eq!(
        managed(&s),
        json!(["com.adguard.browser_extension_host.nm"])
    );
}

#[test]
fn the_vendors_system_manifest_wins_over_the_built_in_one() {
    let s = scratch();
    install(&s.places.known[1].path, 0o755);
    let system = json!({"name": "com.vault.two", "description": "Vendor", "path": s.places.known[1].path, "type": "stdio", "allowed_origins": ["chrome-extension://vendor/"]});
    std::fs::write(
        s.places.system_dir.join("com.vault.two.json"),
        serde_json::to_vec(&system).expect("json"),
    )
    .expect("system");
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.vault.two"), Some(system));
    std::fs::write(
        s.places.system_dir.join("com.vault.two.json"),
        br#"{"name": "com.vault.two", "type": "stdio", "path": "relative", "allowed_origins": []}"#,
    )
    .expect("broken");
    sync_hosts(&s.data, &s.places);
    assert_eq!(
        manifest(&s, "com.vault.two"),
        Some(built_in_manifest(&s.places.known[1])),
        "an unusable system manifest falls back to the built-in one"
    );
}

#[test]
fn apples_host_comes_only_from_its_own_registration() {
    let s = scratch();
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.apple.passwordmanager"), None);
    let tool = s.apps.join("Helper/helper").to_string_lossy().into_owned();
    install(&tool, 0o755);
    let apple = json!({"name": "com.apple.passwordmanager", "path": tool, "type": "stdio", "allowed_origins": ["chrome-extension://apple/"]});
    std::fs::write(
        s.places.system_dir.join("com.apple.passwordmanager.json"),
        serde_json::to_vec(&apple).expect("json"),
    )
    .expect("system");
    assert_eq!(sync_hosts(&s.data, &s.places).registered, 1);
    assert_eq!(manifest(&s, "com.apple.passwordmanager"), Some(apple));
}

#[test]
fn a_manifest_ardia_didnt_write_is_left_alone() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    let dir = hosts_dir(&s.data);
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("com.vault.one.json"), b"{\"theirs\": true}").expect("theirs");
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(probe.kept_theirs, 1);
    assert_eq!(probe.registered, 0);
    assert_eq!(manifest(&s, "com.vault.one"), Some(json!({"theirs": true})));
    assert_eq!(managed(&s), Value::Null, "nothing of ours to list");

    std::fs::remove_file(dir.join("com.vault.one.json")).expect("rm");
    std::os::unix::fs::symlink(s.apps.join("gone.json"), dir.join("com.vault.one.json"))
        .expect("link");
    sync_hosts(&s.data, &s.places);
    assert!(
        std::fs::symlink_metadata(dir.join("com.vault.one.json"))
            .expect("kept")
            .file_type()
            .is_symlink(),
        "a link someone else made stays"
    );
}

#[test]
fn a_helper_path_that_is_a_folder_is_counted_unusable() {
    let s = scratch();
    let folder = &s.places.known[0].path;
    std::fs::create_dir_all(folder).expect("folder");
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(
        probe,
        Probe {
            unusable: 1,
            ..Probe::default()
        }
    );
    assert_eq!(manifest(&s, "com.vault.one"), None);
    let vendor = serde_json::json!({"name": "com.vault.one", "type": "stdio", "allowed_origins": [], "path": folder});
    assert!(!is_usable(&vendor, "com.vault.one"));
}

#[test]
fn an_app_whose_helper_cant_run_is_counted_unusable() {
    let s = scratch();
    install(&s.places.known[0].path, 0o644);
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(
        probe,
        Probe {
            unusable: 1,
            ..Probe::default()
        }
    );
    assert_eq!(manifest(&s, "com.vault.one"), None);
}

#[test]
fn a_listed_name_that_leaves_the_folder_is_never_followed() {
    let s = scratch();
    let dir = hosts_dir(&s.data);
    std::fs::create_dir_all(&dir).expect("dir");
    let outside = s.data.join("keep.json");
    std::fs::write(&outside, b"{}").expect("outside");
    std::fs::write(
        dir.join(MANAGED_LIST),
        br#"["../keep", "UPPER", ".hidden", "ok.name"]"#,
    )
    .expect("list");
    std::fs::write(dir.join("ok.name.json"), b"{}").expect("ours");
    sync_hosts(&s.data, &s.places);
    assert!(outside.exists());
    assert!(
        !dir.join("ok.name.json").exists(),
        "a valid listed name of ours goes"
    );
    assert_eq!(managed(&s), json!([]));
    assert!(!host_name_is_valid("a..b"));
    assert!(!host_name_is_valid("a/b"));
    assert!(host_name_is_valid("org.keepassxc.keepassxc_browser"));
}

#[test]
fn the_launch_counts_are_capped_like_the_old_ones() {
    let props = Probe {
        found: 20,
        registered: 2,
        kept_theirs: 1,
        missing: 0,
        unusable: 3,
    }
    .props();
    assert_eq!(props["native_messaging_hosts"], 16);
    assert_eq!(props["native_messaging_registered"], 2);
    assert_eq!(props["native_messaging_kept_theirs"], 1);
    assert_eq!(props["native_messaging_missing"], 0);
    assert_eq!(props["native_messaging_unusable"], 3);
}

#[test]
fn a_manifest_the_vendor_replaced_after_ardia_wrote_it_becomes_theirs() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let path = hosts_dir(&s.data).join("com.vault.one.json");
    std::fs::write(&path, b"{\"vendor\": true}").unwrap();
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(probe.kept_theirs, 1);
    assert_eq!(manifest(&s, "com.vault.one"), Some(json!({"vendor": true})));
    std::fs::remove_dir_all(s.apps.join("One.app")).unwrap();
    sync_hosts(&s.data, &s.places);
    assert_eq!(
        manifest(&s, "com.vault.one"),
        Some(json!({"vendor": true})),
        "never removed once it's theirs"
    );
}

#[test]
fn a_write_that_fails_keeps_the_manifest_already_there() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let other = s.places.known[0].clone();
    let system = json!({"name": other.name, "path": other.path, "type": "stdio", "allowed_origins": ["chrome-extension://new/"]});
    std::fs::write(
        s.places.system_dir.join("com.vault.one.json"),
        serde_json::to_vec(&system).unwrap(),
    )
    .unwrap();
    let dir = hosts_dir(&s.data);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    sync_hosts(&s.data, &s.places);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        manifest(&s, "com.vault.one"),
        Some(built_in_manifest(&s.places.known[0])),
        "the earlier manifest stays"
    );
    assert_eq!(managed(&s), json!(["com.vault.one"]));
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.vault.one"), Some(system));
}

#[test]
fn a_hosts_folder_that_is_a_link_is_never_written_through() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    let elsewhere = s.apps.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(&s.data).unwrap();
    std::os::unix::fs::symlink(&elsewhere, hosts_dir(&s.data)).unwrap();
    sync_hosts(&s.data, &s.places);
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn a_fifo_where_a_file_should_be_never_blocks_the_sync() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    let dir = hosts_dir(&s.data);
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["com.vault.one.json", MANAGED_LIST, MANAGED_DIGESTS] {
        let path = std::ffi::CString::new(dir.join(name).to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }
    let fifo = std::ffi::CString::new(
        s.places
            .system_dir
            .join("com.vault.two.json")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let (done, finished) = std::sync::mpsc::channel();
    let data = s.data.clone();
    let places = s.places;
    std::thread::spawn(move || done.send(sync_hosts(&data, &places)).unwrap());
    let probe = finished
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the sync finishes");
    assert_eq!(probe.kept_theirs, 1, "a fifo isn't Ardia's to replace");
}

#[test]
fn a_listed_name_without_a_recorded_digest_is_ours_only_in_an_old_ledger() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    install(&s.places.known[1].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let dir = hosts_dir(&s.data);
    let mut digests: serde_json::Map<String, Value> =
        serde_json::from_slice(&std::fs::read(dir.join(MANAGED_DIGESTS)).unwrap()).unwrap();
    digests.remove("com.vault.two");
    std::fs::write(
        dir.join(MANAGED_DIGESTS),
        serde_json::to_vec(&digests).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("com.vault.two.json"), b"{\"vendor\": true}").unwrap();
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.vault.two"), Some(json!({"vendor": true})));
}

#[test]
fn a_manifest_updated_whose_ledger_save_failed_stays_ardias() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let host = s.places.known[0].clone();
    let system = json!({"name": host.name, "path": host.path, "type": "stdio", "allowed_origins": ["chrome-extension://new/"]});
    std::fs::write(
        s.places.system_dir.join("com.vault.one.json"),
        serde_json::to_vec(&system).unwrap(),
    )
    .unwrap();
    FAILING_DIGEST_SAVES.with(|plan| *plan.borrow_mut() = vec![false, true]);
    sync_hosts(&s.data, &s.places);
    FAILING_DIGEST_SAVES.with(|plan| plan.borrow_mut().clear());
    assert_eq!(manifest(&s, "com.vault.one"), Some(system));
    let probe = sync_hosts(&s.data, &s.places);
    assert_eq!(probe.registered, 1, "still Ardia's after the failed save");
    std::fs::remove_dir_all(s.apps.join("One.app")).unwrap();
    std::fs::remove_file(s.places.system_dir.join("com.vault.one.json")).unwrap();
    sync_hosts(&s.data, &s.places);
    assert_eq!(
        manifest(&s, "com.vault.one"),
        None,
        "and removed with its app"
    );
}

#[test]
fn a_failed_ledger_save_ahead_of_a_write_keeps_the_old_manifest() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let host = s.places.known[0].clone();
    let system = json!({"name": host.name, "path": host.path, "type": "stdio", "allowed_origins": ["chrome-extension://new/"]});
    std::fs::write(
        s.places.system_dir.join("com.vault.one.json"),
        serde_json::to_vec(&system).unwrap(),
    )
    .unwrap();
    FAILING_DIGEST_SAVES.with(|plan| *plan.borrow_mut() = vec![true]);
    sync_hosts(&s.data, &s.places);
    FAILING_DIGEST_SAVES.with(|plan| plan.borrow_mut().clear());
    assert_eq!(
        manifest(&s, "com.vault.one"),
        Some(built_in_manifest(&s.places.known[0]))
    );
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.vault.one"), Some(system));
}

#[test]
fn an_old_names_only_ledger_whose_rewrite_fails_keeps_ownership() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    let dir = hosts_dir(&s.data);
    std::fs::remove_file(dir.join(MANAGED_DIGESTS)).unwrap();
    let host = s.places.known[0].clone();
    let system = json!({"name": host.name, "path": host.path, "type": "stdio", "allowed_origins": ["chrome-extension://new/"]});
    std::fs::write(
        s.places.system_dir.join("com.vault.one.json"),
        serde_json::to_vec(&system).unwrap(),
    )
    .unwrap();
    FAILING_MANIFEST_CHANGES.with(|fail| fail.set(true));
    sync_hosts(&s.data, &s.places);
    FAILING_MANIFEST_CHANGES.with(|fail| fail.set(false));
    assert_eq!(
        manifest(&s, "com.vault.one"),
        Some(built_in_manifest(&s.places.known[0]))
    );
    assert!(dir.join(MANAGED_DIGESTS).exists());
    sync_hosts(&s.data, &s.places);
    assert_eq!(
        manifest(&s, "com.vault.one"),
        Some(system),
        "updated on the retry"
    );
}

#[test]
fn a_manifest_that_couldnt_be_removed_is_tried_again() {
    let s = scratch();
    install(&s.places.known[0].path, 0o755);
    sync_hosts(&s.data, &s.places);
    std::fs::remove_dir_all(s.apps.join("One.app")).unwrap();
    FAILING_MANIFEST_CHANGES.with(|fail| fail.set(true));
    sync_hosts(&s.data, &s.places);
    FAILING_MANIFEST_CHANGES.with(|fail| fail.set(false));
    assert!(manifest(&s, "com.vault.one").is_some());
    assert_eq!(
        managed(&s),
        json!(["com.vault.one"]),
        "still listed as Ardia's"
    );
    sync_hosts(&s.data, &s.places);
    assert_eq!(manifest(&s, "com.vault.one"), None, "removed on the retry");
}
