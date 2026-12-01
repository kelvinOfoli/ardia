use std::os::unix::fs::PermissionsExt;

use super::*;

fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn shell(runs: &Runs, body: &str) -> Child {
    runs.spawn(
        Path::new("/bin/sh"),
        &["-c".to_owned(), body.to_owned()],
        &[("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
        &std::env::temp_dir(),
    )
    .expect("started")
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn read_pid(path: &Path) -> i32 {
    assert!(until(Duration::from_secs(5), || std::fs::read_to_string(
        path
    )
    .is_ok_and(|t| t.trim().parse::<i32>().is_ok())));
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn a_command_gives_its_exit_code_and_what_it_left_running_is_ended() {
    let runs = Runs::default();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        runs.wait(shell(&runs, "exit 3"), STEP_DEADLINE, STEP_GRACE),
        Ended::Code(3)
    );
    let left = dir.path().join("left");
    let child = shell(
        &runs,
        &format!("sleep 30 & echo $! > {}; exit 0", left.display()),
    );
    let started = Instant::now();
    assert_eq!(
        runs.wait(child, STEP_DEADLINE, Duration::from_millis(500)),
        Ended::Code(0)
    );
    let orphan = read_pid(&left);
    assert!(
        until(Duration::from_secs(2), || !alive(orphan)),
        "the group is ended"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(runs.running(), 0);
}

#[test]
fn a_command_past_its_deadline_is_killed_and_fails() {
    let runs = Runs::default();
    let child = shell(&runs, "trap '' TERM; sleep 30");
    let started = Instant::now();
    assert_eq!(
        runs.wait(
            child,
            Duration::from_millis(200),
            Duration::from_millis(200)
        ),
        Ended::Failed
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(runs.running(), 0);
}

#[test]
fn quitting_ends_running_groups_counts_how_and_refuses_new_ones() {
    let runs: &'static Runs = Box::leak(Box::new(Runs::default()));
    let polite = shell(runs, "sleep 30");
    let stubborn = shell(runs, "trap '' TERM; while true; do sleep 1; done");
    let waiters: Vec<_> = [polite, stubborn]
        .into_iter()
        .map(|child| std::thread::spawn(move || runs.wait(child, STEP_DEADLINE, STEP_GRACE)))
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let stops = runs.stop_for_quit(Duration::from_millis(300), QUIT_BUDGET);
    assert_eq!(
        stops,
        QuitStops {
            exited_on_term: 1,
            killed: 1
        }
    );
    assert!(started.elapsed() < QUIT_BUDGET + Duration::from_millis(500));
    for waiter in waiters {
        assert_eq!(waiter.join().unwrap(), Ended::Interrupted);
    }
    assert_eq!(runs.running(), 0);
    assert!(runs.is_quitting());
    assert_eq!(
        runs.spawn(Path::new("/bin/true"), &[], &[], &std::env::temp_dir())
            .err(),
        Some(NotStarted::Quitting)
    );
    assert_eq!(
        runs.stop_for_quit(QUIT_GRACE, QUIT_BUDGET),
        QuitStops::default()
    );
}

fn places(root: &Path) -> Places {
    let mut places = Places::new(root.join("Programs"), root.join("bin"));
    places.confined = Some(root.to_path_buf());
    places
}

fn version(places: &Places, plugin: &str, version: &str) -> PathBuf {
    let store = places.plugin_store(plugin);
    let folder = store.join(version);
    std::fs::create_dir_all(folder.join(LEASES)).unwrap();
    let current = store.join(programs::CURRENT);
    let _ = std::fs::remove_file(&current);
    std::os::unix::fs::symlink(version, &current).unwrap();
    folder
}

fn run_of(places: &Places, steps: &[(&str, &[&str])], asked: bool) -> Run {
    Run {
        plugin: "kit".into(),
        version: "1.0.0-abc".into(),
        steps: steps
            .iter()
            .map(|(p, a)| ((*p).to_owned(), a.iter().map(|s| (*s).to_owned()).collect()))
            .collect(),
        places: places.clone(),
        trusted: Box::new(|_| true),
        environment: vec![("PATH".into(), "/usr/bin:/bin".into())],
        still_asked: Box::new(move || asked),
    }
}

#[test]
fn every_command_runs_in_order_once_per_version() {
    let runs = Runs::default();
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let places = places(&root);
    let folder = version(&places, "kit", "1.0.0-abc");
    let log = root.join("log");
    script(
        &folder.join("bin/kit"),
        &format!("echo \"$*\" >> {}", log.display()),
    );
    assert!(needs_run(&places, "kit", "1.0.0-abc"));
    let run = run_of(
        &places,
        &[
            ("bin/kit", &["skills", "install", "--auto"]),
            ("bin/kit", &["skills", "refresh"]),
        ],
        true,
    );
    assert_eq!(run_steps(&runs, &run), Outcome::Marked);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "skills install --auto\nskills refresh\n"
    );
    assert!(!needs_run(&places, "kit", "1.0.0-abc"));
    assert!(!folder.join(CLAIM).exists(), "the claim is let go");
    assert_eq!(std::fs::read_dir(folder.join(LEASES)).unwrap().count(), 0);
}

#[test]
fn a_failed_command_leaves_the_version_to_run_again() {
    let runs = Runs::default();
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let places = places(&root);
    let folder = version(&places, "kit", "1.0.0-abc");
    let ran = root.join("ran");
    script(&folder.join("bin/fail"), "exit 1");
    script(&folder.join("bin/ok"), &format!("touch {}", ran.display()));
    let run = run_of(&places, &[("bin/fail", &[]), ("bin/ok", &[])], true);
    assert_eq!(run_steps(&runs, &run), Outcome::Failed);
    assert!(ran.exists(), "the later commands still run");
    assert!(needs_run(&places, "kit", "1.0.0-abc"));
}

#[test]
fn nothing_runs_from_a_copy_that_isnt_current_trusted_or_still_asked_for() {
    let runs = Runs::default();
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let places = places(&root);
    let folder = version(&places, "kit", "1.0.0-abc");
    let ran = root.join("ran");
    script(&folder.join("bin/kit"), &format!("touch {}", ran.display()));
    assert_eq!(
        run_steps(&runs, &run_of(&places, &[("bin/kit", &[])], false)),
        Outcome::Held
    );
    let mut untrusted = run_of(&places, &[("bin/kit", &[])], true);
    untrusted.trusted = Box::new(|_| false);
    assert_eq!(run_steps(&runs, &untrusted), Outcome::Failed);
    assert_eq!(
        run_steps(&runs, &run_of(&places, &[("../kit", &[])], true)),
        Outcome::Failed
    );
    version(&places, "kit", "2.0.0-def");
    assert_eq!(
        run_steps(&runs, &run_of(&places, &[("bin/kit", &[])], true)),
        Outcome::Held
    );
    assert!(!ran.exists());
    assert!(needs_run(&places, "kit", "1.0.0-abc"));
}

#[test]
fn a_live_claim_holds_the_version_and_a_stale_one_is_taken_over() {
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let places = places(&root);
    let folder = version(&places, "kit", "1.0.0-abc");
    assert!(claim(&places, "kit", "1.0.0-abc"));
    assert!(!claim(&places, "kit", "1.0.0-abc"), "this process holds it");
    release(&places, "kit", "1.0.0-abc");
    std::fs::write(folder.join(CLAIM), "999999\n").unwrap();
    assert!(claim(&places, "kit", "1.0.0-abc"), "a gone process's claim");
    release(&places, "kit", "1.0.0-abc");
    std::os::unix::fs::symlink("/etc/hosts", folder.join(CLAIM)).unwrap();
    assert!(!claim(&places, "kit", "1.0.0-abc") || !folder.join(CLAIM).is_symlink());
}

#[test]
fn quit_stops_reach_the_next_launch_only_under_the_same_consent() {
    let _started = crate::telemetry::test_client::start_isolated(true);
    let dir = tempfile::tempdir().unwrap();
    let stops = QuitStops {
        exited_on_term: 2,
        killed: 1,
    };
    record_quit_stops(dir.path(), stops, "epoch-a");
    record_quit_stops(dir.path(), stops, "epoch-a");
    record_quit_stops(dir.path(), QuitStops::default(), "epoch-a");
    assert_eq!(
        take_quit_stops(dir.path(), "epoch-a"),
        QuitStops {
            exited_on_term: 4,
            killed: 2
        }
    );
    assert!(!dir.path().join(QUIT_STOPS_FILE).exists());
    record_quit_stops(dir.path(), stops, "epoch-a");
    assert_eq!(take_quit_stops(dir.path(), "epoch-b"), QuitStops::default());
    record_quit_stops(dir.path(), stops, "");
    assert!(!dir.path().join(QUIT_STOPS_FILE).exists());
    let _ = ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref());
    record_quit_stops(dir.path(), stops, "epoch-c");
    take_quit_stops(dir.path(), "epoch-c");
    let counts = ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref());
    assert_eq!(
        counts.get("program_after_update_quit_exits"),
        Some(&json!(2))
    );
    assert_eq!(
        counts.get("program_after_update_quit_kills"),
        Some(&json!(1))
    );
}

#[test]
fn a_test_instance_runs_commands_with_its_own_home() {
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let env = child_environment(&places, root.path(), Some("/scratch/cli"));
    let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    assert_eq!(
        get("HOME"),
        Some(root.path().join(PROGRAMS_HOME).display().to_string())
    );
    assert_eq!(
        get("ARDIA_DATA_DIR"),
        Some(root.path().display().to_string())
    );
    assert_eq!(get("ARDIA_CLI_HOME").as_deref(), Some("/scratch/cli"));
    assert!(
        env.iter().all(|(k, _)| !k.starts_with("ARDIA_")
            || k == "ARDIA_DATA_DIR"
            || k == "ARDIA_CLI_HOME")
    );
}

#[test]
fn quitting_ends_what_a_leader_left_behind_after_it_exits_on_term() {
    let runs: &'static Runs = Box::leak(Box::new(Runs::default()));
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left");
    let child = shell(
        runs,
        &format!(
            "(trap '' TERM; exec sleep 30) & echo $! > {}; wait",
            left.display()
        ),
    );
    let orphan = read_pid(&left);
    let waiter = std::thread::spawn(move || runs.wait(child, STEP_DEADLINE, STEP_GRACE));
    let stops = runs.stop_for_quit(Duration::from_millis(300), QUIT_BUDGET);
    assert_eq!(
        stops,
        QuitStops {
            exited_on_term: 0,
            killed: 1
        }
    );
    assert_eq!(waiter.join().unwrap(), Ended::Interrupted);
    assert!(
        until(Duration::from_secs(2), || !alive(orphan)),
        "the child is killed too"
    );
    assert_eq!(runs.running(), 0);
}
