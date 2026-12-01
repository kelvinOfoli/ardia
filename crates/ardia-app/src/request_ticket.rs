use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const ANSWER_MARGIN: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
pub struct Ticket {
    deadline: Instant,
    abandoned: Arc<AtomicBool>,
}

impl Ticket {
    pub fn admitted(at: Instant, wait: Duration, abandoned: Arc<AtomicBool>) -> Self {
        Self {
            deadline: at + wait.saturating_sub(ANSWER_MARGIN),
            abandoned,
        }
    }

    pub fn live(&self) -> bool {
        !self.abandoned.load(Ordering::Acquire) && Instant::now() < self.deadline
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

thread_local! {
    static CURRENT: RefCell<Vec<Option<Ticket>>> = const { RefCell::new(Vec::new()) };
}

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

pub fn current() -> Option<Ticket> {
    CURRENT.with(|stack| stack.borrow().last().cloned().flatten())
}

pub fn live() -> bool {
    current().is_none_or(|ticket| ticket.live())
}

pub fn under<R>(ticket: Option<Ticket>, run: impl FnOnce() -> R) -> R {
    CURRENT.with(|stack| stack.borrow_mut().push(ticket));
    let _restore = Restore;
    run()
}

pub fn carried<F: Future>(ticket: Option<Ticket>, future: F) -> impl Future<Output = F::Output> {
    let mut future = Box::pin(future);
    std::future::poll_fn(move |cx| under(ticket.clone(), || future.as_mut().poll(cx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_dies_when_abandoned_or_past_its_deadline_and_follows_its_futures() {
        let abandoned = Arc::new(AtomicBool::new(false));
        let ticket = Ticket::admitted(Instant::now(), Duration::from_secs(10), abandoned.clone());
        assert!(live(), "outside a request nothing is refused");
        under(Some(ticket.clone()), || assert!(live()));
        let carried_live = carried(Some(ticket), async { live() });
        abandoned.store(true, Ordering::Release);
        assert!(!futures::executor::block_on(carried_live));
        assert!(live(), "the ticket ends with its scope");
        let late = Ticket::admitted(
            Instant::now() - Duration::from_secs(1),
            Duration::from_millis(500),
            Arc::default(),
        );
        assert!(!late.live());
    }
}
