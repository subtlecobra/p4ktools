//! A value that is costly to make and asked for twice in a short time: the second ask takes what the first made (or waits for it)
//! instead of making it again. It is let go of once both have had it, or after a while.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// How many values are kept at once; the oldest goes first.
const SLOTS: usize = 2;
/// How many asks a value is kept for, the one that made it among them.
const ASKS: usize = 2;

struct Slot<K, V> {
    key: K,
    value: Arc<OnceLock<V>>,
    asks: usize,
}

pub(crate) struct Keep<K, V> {
    slots: Mutex<Vec<Slot<K, V>>>,
    held_for: Duration,
}

impl<K: Clone + PartialEq + Send + 'static, V: Clone + Send + Sync + 'static> Keep<K, V> {
    pub(crate) const fn new(held_for: Duration) -> Self {
        Keep {
            slots: Mutex::new(Vec::new()),
            held_for,
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, Vec<Slot<K, V>>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The value of `key`, made by `make` unless it is kept or being made.
    pub(crate) fn get(&'static self, key: K, make: impl FnOnce() -> V) -> V {
        let value = {
            let mut slots = self.slots();
            match slots.iter().position(|s| s.key == key) {
                Some(at) => {
                    slots[at].asks += 1;
                    if slots[at].asks >= ASKS {
                        slots.remove(at).value
                    } else {
                        slots[at].value.clone()
                    }
                }
                None => {
                    if slots.len() >= SLOTS {
                        slots.remove(0);
                    }
                    let value = Arc::new(OnceLock::new());
                    slots.push(Slot {
                        key: key.clone(),
                        value: value.clone(),
                        asks: 1,
                    });
                    self.let_go_later(key, &value);
                    value
                }
            }
        };
        value.get_or_init(make);
        // the last one that wants it takes it as it is
        match Arc::try_unwrap(value) {
            Ok(once) => once.into_inner().expect("made above"),
            Err(shared) => shared.get().expect("made above").clone(),
        }
    }

    /// Drops the value of `key` after a while, when the second ask has not come.
    fn let_go_later(&'static self, key: K, value: &Arc<OnceLock<V>>) {
        let value = Arc::downgrade(value);
        let held_for = self.held_for;
        // without a thread the value stays until the slot is wanted for another
        let _ = std::thread::Builder::new().spawn(move || {
            std::thread::sleep(held_for);
            self.slots()
                .retain(|s| s.key != key || !std::ptr::eq(Arc::as_ptr(&s.value), value.as_ptr()));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn two_asks_make_it_once_and_a_third_makes_it_again() {
        static KEEP: Keep<u8, usize> = Keep::new(LONG);
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let make = || MADE.fetch_add(1, Ordering::SeqCst);
        assert_eq!(KEEP.get(1, make), 0);
        assert_eq!(KEEP.get(1, make), 0);
        assert!(KEEP.slots().is_empty());
        assert_eq!(KEEP.get(1, make), 1);
        assert_eq!(KEEP.get(2, make), 2);
    }

    #[test]
    fn an_ask_while_it_is_made_waits_for_it() {
        static KEEP: Keep<u8, usize> = Keep::new(LONG);
        let (started, has_started) = std::sync::mpsc::channel();
        let first = std::thread::spawn(move || {
            KEEP.get(1, || {
                started.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                7
            })
        });
        has_started.recv().unwrap();
        assert_eq!(KEEP.get(1, || 8), 7);
        assert_eq!(first.join().unwrap(), 7);
    }

    #[test]
    fn it_goes_after_a_while_and_the_oldest_goes_for_a_new_one() {
        static SHORT: Keep<u8, usize> = Keep::new(Duration::from_millis(10));
        SHORT.get(1, || 1);
        std::thread::sleep(Duration::from_millis(200));
        assert!(SHORT.slots().is_empty());
        static FULL: Keep<u8, usize> = Keep::new(LONG);
        for key in 0..=SLOTS as u8 {
            FULL.get(key, || 0);
        }
        assert_eq!(FULL.slots().iter().map(|s| s.key).collect::<Vec<_>>(), [1, 2]);
    }
}
