//! A budget shared by work that takes much memory while it runs: each piece says how much it weighs and waits until that fits
//! next to what runs already, in the order of asking.

use std::sync::{Condvar, Mutex, MutexGuard};

/// What runs now, and the queue: the ticket the next caller takes and the one whose turn it is.
#[derive(Default)]
struct State {
    used: u64,
    next: u64,
    turn: u64,
}

pub struct Budget {
    limit: u64,
    state: Mutex<Option<State>>,
    changed: Condvar,
}

/// The share of one piece of work; given back when dropped.
pub struct Share<'a> {
    budget: &'a Budget,
    weight: u64,
}

impl Budget {
    pub const fn new(limit: u64) -> Self {
        Budget {
            limit,
            state: Mutex::new(None),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<State>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until `weight` fits. One heavier than the whole budget counts as all of it, so it runs alone.
    pub fn take(&self, weight: u64) -> Share<'_> {
        let weight = weight.min(self.limit);
        let mut guard = self.lock();
        let state = guard.get_or_insert_with(State::default);
        let ticket = state.next;
        state.next += 1;
        while guard
            .as_ref()
            .is_some_and(|s| s.turn != ticket || s.used + weight > self.limit)
        {
            guard = self.changed.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        if let Some(s) = guard.as_mut() {
            s.turn += 1;
            s.used += weight;
        }
        // the next in line may fit as well
        self.changed.notify_all();
        Share {
            budget: self,
            weight,
        }
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.budget.lock().as_mut() {
            s.used -= self.weight;
        }
        self.budget.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn no_more_than_the_budget_runs_at_once_and_a_heavy_one_runs_alone() {
        let budget = Budget::new(10);
        let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
        std::thread::scope(|scope| {
            for weight in [4, 4, 4, 25, 4, 1, 25, 6] {
                let (budget, now, most) = (&budget, &now, &most);
                scope.spawn(move || {
                    let _share = budget.take(weight);
                    let weight = weight.min(10);
                    most.fetch_max(
                        now.fetch_add(weight, Ordering::SeqCst) + weight,
                        Ordering::SeqCst,
                    );
                    std::thread::sleep(std::time::Duration::from_millis(3));
                    now.fetch_sub(weight, Ordering::SeqCst);
                });
            }
        });
        assert!(most.load(Ordering::SeqCst) <= 10);
        assert_eq!(
            budget.lock().as_ref().map(|s| (s.used, s.turn)),
            Some((0, 8))
        );
    }
}
