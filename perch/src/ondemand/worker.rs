//! One lane per window. A slow file read must not turn a typing burst into
//! hundreds of OS threads blocked on the same mutex.
use std::{
    io,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

type Task = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct State {
    running: bool,
    pending: Option<Task>,
}

#[derive(Default)]
pub(super) struct Worker {
    state: Mutex<State>,
    changed: Condvar,
}

impl Worker {
    // Called while the window still holds its live-token lock. This serializes
    // replacement with cancellation, including when dispatchers arrive late.
    pub(super) fn submit(self: &Arc<Self>, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.running {
            let worker = Arc::clone(self);
            thread::Builder::new()
                .name("ReadOnlySearch".into())
                .spawn(move || worker.drain())?;
            state.running = true;
        }
        let obsolete = state.pending.replace(Box::new(f));
        drop(state);
        self.changed.notify_one();
        drop(obsolete);
        Ok(())
    }

    fn drain(&self) {
        loop {
            let task = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let (mut state, _) = self
                    .changed
                    .wait_timeout_while(state, Duration::from_millis(600), |s| s.pending.is_none())
                    .unwrap_or_else(|e| e.into_inner());
                let Some(task) = state.pending.take() else {
                    state.running = false;
                    return;
                };
                task
            };
            // The job reports parser failures to its caller. Keep the lane
            // usable even if unrelated bookkeeping panics during cleanup.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn last_request_survives_a_stalled_reader() {
        let worker = Arc::new(Worker::default());
        let (start, ready) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        worker
            .submit(move || {
                start.send(thread::current().id()).unwrap();
                hold.recv_timeout(Duration::from_secs(10)).unwrap();
            })
            .unwrap();
        let id = ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let (tx, rx) = mpsc::channel();
        for i in 1..=100_000 {
            let tx = tx.clone();
            worker
                .submit(move || tx.send((thread::current().id(), i)).unwrap())
                .unwrap();
        }
        drop(tx);
        assert!(rx.try_recv().is_err());
        release.send(()).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            (id, 100_000)
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        // After the lane retires it can be used again without a missed wakeup.
        let limit = std::time::Instant::now() + Duration::from_secs(5);
        while worker.state.lock().unwrap().running {
            assert!(std::time::Instant::now() < limit);
            thread::sleep(Duration::from_millis(10));
        }
        let (tx, rx) = mpsc::channel();
        worker.submit(move || tx.send(1).unwrap()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    }
}
