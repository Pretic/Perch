//! A window message is a wake-up, not a delivery receipt. A delayed or lost
//! wake-up must not trap a completed installer in the busy state.
use crate::closing::Instance;
use serde_json::{json, Value};
use std::sync::mpsc::{Receiver, TryRecvError};

pub type Event = (Value, Option<Instance>);
pub type Inbox = Option<Receiver<Event>>;

pub fn next(rx: &mut Inbox) -> Option<Event> {
    let event = match rx.as_ref()?.try_recv() {
        Ok(event) => event,
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => (
            json!({"type":"error","text":"未能确认安装结果。请检查已安装的应用列表，再重新打开安装程序。"}),
            None,
        ),
    };
    if event.0["type"] != "stage" {
        *rx = None;
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn stop_waiting_if_worker_leaves_without_a_verdict() {
        let (tx, rx) = channel();
        let mut inbox = Some(rx);
        assert!(next(&mut inbox).is_none());
        drop(tx);
        assert_eq!(next(&mut inbox).unwrap().0["type"], "error");
        assert!(next(&mut inbox).is_none());
    }

    #[test]
    fn coalesced_progress_and_duplicate_notifications_have_one_verdict() {
        for round in 0..10_000 {
            let (tx, rx) = channel();
            let mut inbox = Some(rx);
            let mut received = 0;
            for i in 0..6 {
                tx.send((json!({"type":"stage","value":i}), None)).unwrap();
                // Drop alternating patterns of simulated window wake-ups.
                if round & (1 << i) != 0 {
                    while let Some((ev, _)) = next(&mut inbox) {
                        assert_eq!(ev["value"], received);
                        received += 1;
                    }
                }
            }
            let result = ["done", "blocked", "error"][round % 3];
            tx.send((json!({"type":result}), None)).unwrap();
            drop(tx);
            // A single timer tick can deliver the entire undrained queue.
            while let Some((ev, _)) = next(&mut inbox) {
                if received < 6 {
                    assert_eq!(ev["value"], received)
                } else {
                    assert_eq!(ev["type"], result)
                }
                received += 1;
            }
            assert_eq!(received, 7);
            assert!(inbox.is_none() && next(&mut inbox).is_none());
        }
    }
}
