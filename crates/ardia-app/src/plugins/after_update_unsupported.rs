use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::programs::Places;

pub const QUIT_GRACE: Duration = Duration::from_secs(1);
pub const QUIT_BUDGET: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuitStops {
    pub exited_on_term: u64,
    pub killed: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Marked,
    Failed,
    Held,
}

pub struct Run {
    pub plugin: String,
    pub version: String,
    pub steps: Vec<(String, Vec<String>)>,
    pub places: Places,
    pub trusted: Box<dyn Fn(&Path) -> bool + Send>,
    pub environment: Vec<(String, String)>,
    pub still_asked: Box<dyn Fn() -> bool + Send>,
}

#[derive(Default)]
pub struct Runs {
    quitting: AtomicBool,
}

static RUNS: std::sync::LazyLock<Runs> = std::sync::LazyLock::new(Runs::default);

pub fn runs() -> &'static Runs {
    &RUNS
}

impl Runs {
    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Acquire)
    }

    pub fn running(&self) -> usize {
        0
    }

    pub fn begin_quit(&self) {
        self.quitting.store(true, Ordering::Release);
    }

    pub fn stop_for_quit(&self, grace: Duration, budget: Duration) -> QuitStops {
        let _ = (grace, budget);
        QuitStops::default()
    }
}

pub fn needs_run(places: &Places, plugin: &str, version: &str) -> bool {
    let _ = (places, plugin, version);
    false
}

pub fn child_environment(
    places: &Places,
    data_dir: &Path,
    cli_home: Option<&str>,
) -> Vec<(String, String)> {
    let _ = (places, data_dir, cli_home);
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| !k.starts_with("ARDIA_"))
        .collect()
}

pub fn run_steps(runs: &Runs, run: &Run) -> Outcome {
    let _ = (runs, run);
    log::warn!("plugin after-update steps need Ardia on macOS or Linux for now");
    Outcome::Failed
}

pub fn record_quit_stops(data_dir: &Path, stops: QuitStops, consent: &str) {
    let _ = (data_dir, stops, consent);
}

pub fn take_quit_stops(data_dir: &Path, consent: &str) -> QuitStops {
    let _ = (data_dir, consent);
    QuitStops::default()
}
