//! Fans the watchers' events out to every island view. A view opens after the watchers have started, and they speak
//! only when something changes, so the latest of each kind of state is kept and handed to a new view first.

use std::mem::{Discriminant, discriminant};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

pub struct Bus<E> {
    inner: Arc<Mutex<Inner<E>>>,
    /// What of an event a later view still needs: None for a passing one (a keypress, a new toast).
    keep: fn(&E) -> Option<E>,
}

struct Inner<E> {
    subs: Vec<Sender<E>>,
    last: Vec<(Discriminant<E>, E)>,
}

impl<E> Clone for Bus<E> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone(), keep: self.keep }
    }
}

impl<E: Clone> Bus<E> {
    pub fn new(keep: fn(&E) -> Option<E>) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { subs: Vec::new(), last: Vec::new() })), keep }
    }

    /// Always true: the bus lives as long as the program, so a watcher never has a reason to stop, even while no
    /// view is open.
    pub fn send(&self, ev: E) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = (self.keep)(&ev) {
            let kind = discriminant(&state);
            match inner.last.iter_mut().find(|(k, _)| *k == kind) {
                Some(slot) => slot.1 = state,
                None => inner.last.push((kind, state)),
            }
        }
        inner.subs.retain(|s| s.send(ev.clone()).is_ok());
        true
    }

    /// A channel that receives the latest state, then every event sent from now on.
    pub fn subscribe(&self) -> Receiver<E> {
        let (tx, rx) = channel();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (_, state) in &inner.last {
            let _ = tx.send(state.clone());
        }
        inner.subs.push(tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    enum E {
        Calendar(u8),
        Volume(u8),
        Toast(u8),
    }

    fn keep(e: &E) -> Option<E> {
        (!matches!(e, E::Toast(_))).then(|| e.clone())
    }

    #[test]
    fn a_late_view_gets_the_latest_state_and_no_old_toasts() {
        let bus = Bus::new(keep);
        assert!(bus.send(E::Calendar(1)), "nobody listening yet is not a reason to stop");
        bus.send(E::Toast(1));
        bus.send(E::Volume(2));
        bus.send(E::Calendar(3));
        let rx = bus.subscribe();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [E::Calendar(3), E::Volume(2)]);
        bus.send(E::Toast(4));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [E::Toast(4)]);
    }

    #[test]
    fn a_closed_view_is_dropped_and_the_others_keep_hearing() {
        let bus = Bus::new(keep);
        let (a, b) = (bus.subscribe(), bus.subscribe());
        drop(a);
        assert!(bus.send(E::Volume(1)));
        assert_eq!(b.try_recv(), Ok(E::Volume(1)));
    }
}
