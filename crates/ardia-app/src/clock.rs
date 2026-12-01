use std::sync::Arc;
use std::time::Instant;

use parking_lot::RwLock;

type Reading = Arc<dyn Fn() -> Instant + Send + Sync>;

#[derive(Clone, Default)]
pub struct Clock(Arc<RwLock<Option<Reading>>>);

impl Clock {
    pub fn now(&self) -> Instant {
        match self.0.read().as_ref() {
            Some(reading) => reading(),
            None => Instant::now(),
        }
    }

    pub fn set(&self, reading: impl Fn() -> Instant + Send + Sync + 'static) {
        *self.0.write() = Some(Arc::new(reading));
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_set_clock_is_read_by_every_copy() {
        let clock = Clock::default();
        let copy = clock.clone();
        let fixed = Instant::now() + Duration::from_secs(60);
        clock.set(move || fixed);
        assert_eq!(copy.now(), fixed);
    }
}
