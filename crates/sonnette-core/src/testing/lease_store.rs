use crate::{Duration, Id, LeaseStore, Quantity, StoredLease, Timestamp};
use std::collections::BTreeMap;

/// The contract of [`LeaseStore`], for the stores that `new_store` creates.
///
/// `new_store` must return an empty store each time. The suite fills the
/// stores with `leases` under `keys`, and compares each one with a plain map
/// after every call. Give it a few distinct keys, and leases with different
/// amounts (extreme ones too) and different expiries.
///
/// Source: `docs/design/api.md`, "Conformance suites"; Doorman
/// store.go:66-103.
///
/// # Panics
///
/// When the implementation breaks the contract, or when there are fewer than
/// two keys or two leases.
pub fn lease_store<K, Q, I, S>(
    mut new_store: impl FnMut() -> S,
    keys: &[K],
    leases: &[StoredLease<Q, I>],
) where
    K: Id,
    Q: Quantity,
    I: Timestamp,
    S: LeaseStore<K, Q, I>,
{
    assert!(keys.len() >= 2, "the suite needs at least two keys");
    assert!(leases.len() >= 2, "the suite needs at least two leases");

    // Each key gets each lease in turn, in place of the one before.
    let mut checked = Checked::new(new_store(), keys);
    for shift in 0..leases.len() {
        checked.fill(leases, shift);
    }

    // Releases, of a known key and then of the same one, now unknown.
    for key in keys {
        checked.release(key);
        checked.release(key);
    }

    // Cleans at each expiry and just after it.
    let nanosecond = <I::Duration as Duration>::from_nanos(1);
    for lease in leases {
        for now in [lease.expiry, lease.expiry.saturating_add(nanosecond)] {
            for shift in 0..leases.len() {
                let mut checked = Checked::new(new_store(), keys);
                checked.fill(leases, shift);
                checked.clean(now);
                checked.clean(now);
                checked.fill(leases, shift + 1);
            }
        }
    }
}

/// A store beside the map that it must agree with.
struct Checked<'a, K, Q, I: Timestamp, S> {
    store: S,
    model: BTreeMap<K, StoredLease<Q, I>>,
    keys: &'a [K],
}

impl<'a, K: Id, Q: Quantity, I: Timestamp, S: LeaseStore<K, Q, I>> Checked<'a, K, Q, I, S> {
    fn new(store: S, keys: &'a [K]) -> Self {
        let checked = Self {
            store,
            model: BTreeMap::new(),
            keys,
        };
        checked.check("creation");
        checked
    }

    /// Assigns a lease to every key, last key first.
    fn fill(&mut self, leases: &[StoredLease<Q, I>], shift: usize) {
        for (i, key) in self.keys.iter().enumerate().rev() {
            let lease = leases[(i + shift) % leases.len()];
            self.store.assign(key.clone(), lease);
            self.model.insert(key.clone(), lease);
            self.check("assign");
        }
    }

    fn release(&mut self, key: &K) {
        self.store.release(key);
        self.model.remove(key);
        self.check("release");
    }

    fn clean(&mut self, now: I) {
        let before = self.model.len();
        self.model.retain(|_, lease| lease.expiry >= now);
        assert_eq!(
            self.store.clean(now),
            before - self.model.len(),
            "clean at {now:?} must remove the leases that expired before, and count them"
        );
        self.check("clean");
    }

    fn check(&self, call: &str) {
        let mut content = Vec::new();
        self.store
            .for_each(&mut |key, lease| content.push((key.clone(), *lease)));
        assert!(
            content.is_sorted_by(|a, b| a.0 < b.0),
            "for_each must visit each key once, in order, after {call}"
        );
        let expected: Vec<_> = self.model.iter().map(|(k, l)| (k.clone(), *l)).collect();
        assert_eq!(content, expected, "the content after {call}");
        for key in self.keys {
            assert_eq!(
                self.store.get(key),
                self.model.get(key),
                "get({key:?}) after {call}"
            );
        }
        let sum = |amount: fn(&StoredLease<Q, I>) -> Q| -> u128 {
            let units = |lease| u128::from(amount(lease).to_units());
            self.model.values().map(units).sum()
        };
        assert_eq!(self.store.sum_has(), sum(|l| l.has), "sum_has after {call}");
        assert_eq!(
            self.store.sum_wants(),
            sum(|l| l.wants),
            "sum_wants after {call}"
        );
        assert_eq!(self.store.len(), self.model.len(), "len after {call}");
        assert_eq!(
            self.store.is_empty(),
            self.model.is_empty(),
            "is_empty after {call}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::lease_store;
    use crate::{LeaseStore, MemoryStore, Nanos, NanosDuration, StoredLease};

    type Lease = StoredLease<u64, Nanos>;

    const KEYS: [(&str, u8); 4] = [("a", 1), ("a", 2), ("b", 1), ("c", 0)];

    fn leases() -> Vec<Lease> {
        [(0, 0, 10), (5, 9, 11), (7, 7, 10), (u64::MAX, u64::MAX, 30)]
            .map(|(has, wants, expiry)| StoredLease {
                has,
                wants,
                expiry: Nanos(expiry),
                refresh_interval: NanosDuration(expiry / 2),
            })
            .to_vec()
    }

    #[test]
    fn the_default_store_conforms() {
        lease_store(MemoryStore::default, &KEYS, &leases());
    }

    #[test]
    fn the_default_store_conforms_with_a_narrow_quantity() {
        let leases = [10, 11].map(|expiry| StoredLease {
            has: u32::MAX,
            wants: u32::MAX,
            expiry: core::time::Duration::from_secs(expiry),
            refresh_interval: core::time::Duration::from_secs(5),
        });
        lease_store(MemoryStore::default, &[1, 2, 3], &leases);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        CleansAtTheExpiry,
        KeepsTheReplacedSum,
        VisitsBackwards,
    }

    /// A store that gets one thing wrong.
    struct Faulty<K> {
        inner: MemoryStore<K, u64, Nanos>,
        fault: Fault,
        replaced: u128,
    }

    impl<K: crate::Id> LeaseStore<K, u64, Nanos> for Faulty<K> {
        fn get(&self, key: &K) -> Option<&Lease> {
            self.inner.get(key)
        }
        fn assign(&mut self, key: K, lease: Lease) {
            if self.fault == Fault::KeepsTheReplacedSum {
                self.replaced += self.inner.get(&key).map_or(0, |old| u128::from(old.has));
            }
            self.inner.assign(key, lease);
        }
        fn release(&mut self, key: &K) {
            self.inner.release(key);
        }
        fn clean(&mut self, now: Nanos) -> usize {
            let early = u64::from(self.fault == Fault::CleansAtTheExpiry);
            self.inner.clean(Nanos(now.0 + early))
        }
        fn sum_has(&self) -> u128 {
            self.inner.sum_has() + self.replaced
        }
        fn sum_wants(&self) -> u128 {
            self.inner.sum_wants()
        }
        fn len(&self) -> usize {
            self.inner.len()
        }
        fn for_each(&self, f: &mut dyn FnMut(&K, &Lease)) {
            let mut all = Vec::new();
            self.inner.for_each(&mut |k, l| all.push((k.clone(), *l)));
            if self.fault == Fault::VisitsBackwards {
                all.reverse();
            }
            for (key, lease) in &all {
                f(key, lease);
            }
        }
    }

    fn run(fault: Fault) {
        let new_store = || Faulty {
            inner: MemoryStore::new(),
            fault,
            replaced: 0,
        };
        lease_store(new_store, &KEYS, &leases());
    }

    #[test]
    fn a_second_store_can_conform() {
        run(Fault::None);
    }

    #[test]
    #[should_panic(expected = "must remove the leases that expired before")]
    fn a_store_that_cleans_too_early_is_refused() {
        run(Fault::CleansAtTheExpiry);
    }

    #[test]
    #[should_panic(expected = "sum_has after assign")]
    fn a_store_with_a_stale_sum_is_refused() {
        run(Fault::KeepsTheReplacedSum);
    }

    #[test]
    #[should_panic(expected = "for_each must visit each key once, in order")]
    fn a_store_that_visits_out_of_order_is_refused() {
        run(Fault::VisitsBackwards);
    }
}
