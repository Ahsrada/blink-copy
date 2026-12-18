//! Bound synchronous copy calls independently of the workers closing files.
use std::sync::{Condvar, Mutex};

pub(crate) struct Slots {
    free: Mutex<usize>,
    ready: Condvar,
}

impl Slots {
    pub(crate) fn new(limit: usize) -> Self {
        assert!(limit > 0);
        Self {
            free: Mutex::new(limit),
            ready: Condvar::new(),
        }
    }

    pub(crate) fn acquire(&self) -> Permit<'_> {
        let mut free = self
            .ready
            .wait_while(self.free.lock().unwrap(), |n| *n == 0)
            .unwrap();
        *free -= 1;
        Permit(self)
    }
}

pub(crate) struct Permit<'a>(&'a Slots);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, mpsc},
        thread,
        time::Duration,
    };

    #[test]
    fn each_permit_returns_one_slot_even_on_early_error() {
        let slots = Slots::new(2);
        let first = slots.acquire();
        assert_eq!(*slots.free.lock().unwrap(), 1);
        let fail = || {
            let _second = slots.acquire();
            assert_eq!(*slots.free.lock().unwrap(), 0);
            Err::<(), _>("copy failed")
        };
        assert!(fail().is_err());
        assert_eq!(*slots.free.lock().unwrap(), 1);
        drop(first);
        assert_eq!(*slots.free.lock().unwrap(), 2);
    }

    #[test]
    fn releasing_the_last_busy_slot_wakes_a_waiter() {
        let slots = Arc::new(Slots::new(1));
        let busy = slots.acquire();
        let waiting = Arc::clone(&slots);
        let (start, started) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let worker = thread::spawn(move || {
            start.send(()).unwrap();
            let _permit = waiting.acquire();
            done.send(()).unwrap();
        });
        let timeout = Duration::from_secs(5);
        started.recv_timeout(timeout).unwrap();
        assert_eq!(finished.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(busy);
        finished.recv_timeout(timeout).unwrap();
        worker.join().unwrap();
        assert_eq!(*slots.free.lock().unwrap(), 1);
    }
}
