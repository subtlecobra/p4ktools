//! A budget shared by work that takes much memory while it runs: each piece says how much it weighs and waits until that fits
//! next to what runs already. The most urgent goes first, in the order of asking among equals, and work that nobody waits for
//! any more leaves the line without running.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How soon someone needs a piece of work; the smaller goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    /// Part of the view on screen.
    Screen,
    /// Someone waits for it.
    Waited,
    /// Whoever asked has not asked again for a while.
    Lagging,
    /// Nobody watches it being made.
    Background,
}

/// What the one who asks says about a piece of work, while it waits: how urgent it is, or `None` once nobody wants it.
pub type Demand = Arc<dyn Fn() -> Option<Urgency> + Send + Sync>;

thread_local! {
    static DEMAND: RefCell<Option<Demand>> = const { RefCell::new(None) };
}

/// Runs `work` with `demand` as what this thread says about the builds it asks for.
pub fn with_demand<T>(demand: Demand, work: impl FnOnce() -> T) -> T {
    struct Back(Option<Demand>);
    impl Drop for Back {
        fn drop(&mut self) {
            DEMAND.set(self.0.take());
        }
    }
    let _back = Back(DEMAND.replace(Some(demand)));
    work()
}

/// What this thread says about its builds: without `with_demand` it waits for the answer itself.
pub(crate) fn demand() -> Demand {
    DEMAND
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| Arc::new(|| Some(Urgency::Waited)))
}

/// The most urgent of what several who wait for one piece of work say about it.
pub(crate) fn most_urgent(demands: &[Demand]) -> Option<Urgency> {
    demands.iter().filter_map(|d| d()).min()
}

/// How often a waiting piece asks again how urgent it is.
const ASK_AGAIN: Duration = Duration::from_millis(100);

/// What runs now, and the line: each waiting piece by its urgency and the number it came with.
#[derive(Default)]
struct State {
    used: u64,
    next: u64,
    line: BTreeSet<(Urgency, u64)>,
}

pub struct Budget {
    limit: AtomicU64,
    state: Mutex<State>,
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
            limit: AtomicU64::new(limit),
            state: Mutex::new(State {
                used: 0,
                next: 0,
                line: BTreeSet::new(),
            }),
            changed: Condvar::new(),
        }
    }

    pub fn set_limit(&self, limit: u64) {
        self.limit.store(limit, Ordering::Relaxed);
        self.changed.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until `weight` fits and no more urgent piece waits. One heavier than the whole budget counts as all of it, so
    /// it runs alone. `None` when `demand` says on the way that nobody wants the work.
    pub fn take(
        &self,
        weight: u64,
        demand: impl Fn() -> Option<Urgency>,
    ) -> Option<Share<'_>> {
        let mut urgency = demand()?;
        let mut state = self.lock();
        let number = state.next;
        state.next += 1;
        state.line.insert((urgency, number));
        loop {
            let limit = self.limit.load(Ordering::Relaxed);
            let weight = weight.min(limit);
            if state.line.first() == Some(&(urgency, number)) && state.used + weight <= limit {
                state.line.remove(&(urgency, number));
                state.used += weight;
                // the next in line may fit as well
                self.changed.notify_all();
                return Some(Share {
                    budget: self,
                    weight,
                });
            }
            state = self
                .changed
                .wait_timeout(state, ASK_AGAIN)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            // asked without the lock: the answer may take locks of its own
            drop(state);
            let now = demand();
            state = self.lock();
            if now != Some(urgency) {
                state.line.remove(&(urgency, number));
                self.changed.notify_all();
                urgency = now?;
                state.line.insert((urgency, number));
            }
        }
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        self.budget.lock().used -= self.weight;
        self.budget.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waited() -> Option<Urgency> {
        Some(Urgency::Waited)
    }

    /// Waits until `n` pieces stand in line.
    fn lined_up(budget: &Budget, n: usize) {
        while budget.lock().line.len() != n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn no_more_than_the_budget_runs_at_once_and_a_heavy_one_runs_alone() {
        let budget = Budget::new(10);
        let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
        std::thread::scope(|scope| {
            for weight in [4, 4, 4, 25, 4, 1, 25, 6] {
                let (budget, now, most) = (&budget, &now, &most);
                scope.spawn(move || {
                    let _share = budget.take(weight, waited);
                    let weight = weight.min(10);
                    most.fetch_max(
                        now.fetch_add(weight, Ordering::SeqCst) + weight,
                        Ordering::SeqCst,
                    );
                    std::thread::sleep(Duration::from_millis(3));
                    now.fetch_sub(weight, Ordering::SeqCst);
                });
            }
        });
        assert!(most.load(Ordering::SeqCst) <= 10);
        assert_eq!(budget.lock().used, 0);
    }

    #[test]
    fn the_most_urgent_goes_first_and_equals_in_the_order_of_asking() {
        let budget = Budget::new(1);
        let order = Mutex::new(Vec::new());
        let held = budget.take(1, waited);
        std::thread::scope(|scope| {
            let asked = [
                ("background", Urgency::Background),
                ("first", Urgency::Waited),
                ("second", Urgency::Waited),
                ("screen", Urgency::Screen),
            ];
            for (i, (name, urgency)) in asked.into_iter().enumerate() {
                let (budget, order) = (&budget, &order);
                scope.spawn(move || {
                    let _share = budget.take(1, || Some(urgency));
                    order.lock().unwrap().push(name);
                });
                lined_up(budget, i + 1);
            }
            drop(held);
        });
        assert_eq!(
            *order.lock().unwrap(),
            ["screen", "first", "second", "background"]
        );
    }

    #[test]
    fn work_nobody_wants_any_more_leaves_the_line() {
        let budget = Budget::new(1);
        let wanted = std::sync::atomic::AtomicBool::new(true);
        let held = budget.take(1, waited);
        std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                budget
                    .take(1, || wanted.load(Ordering::SeqCst).then_some(Urgency::Screen))
                    .is_none()
            });
            lined_up(&budget, 1);
            wanted.store(false, Ordering::SeqCst);
            assert!(left.join().unwrap());
        });
        assert!(budget.lock().line.is_empty());
        drop(held);
        assert!(budget.take(1, waited).is_some());
    }

    #[test]
    fn a_thread_waits_itself_unless_it_says_otherwise() {
        assert_eq!(demand()(), Some(Urgency::Waited));
        let inside = with_demand(Arc::new(|| None), || demand()());
        assert_eq!(inside, None);
        assert_eq!(demand()(), Some(Urgency::Waited));
        let both: [Demand; 2] = [Arc::new(|| None), Arc::new(|| Some(Urgency::Lagging))];
        assert_eq!(most_urgent(&both), Some(Urgency::Lagging));
    }
}
