//! Where the allocator keeps the leases of one resource.

use crate::{Id, Quantity, Timestamp};
use std::collections::BTreeMap;

/// A lease as the allocator records it.
///
/// Source: Doorman store.go:20-36, without the subclients
/// (`docs/design/deviations.md`, D13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredLease<Q, I: Timestamp> {
    /// The capacity granted. Doorman store.go:28-29.
    pub has: Q,
    /// The capacity asked for. Doorman store.go:31-32.
    pub wants: Q,
    /// The last point at which the lease is valid, on the clock of the
    /// allocator. Doorman store.go:21-22.
    pub expiry: I,
    /// How often the client should ask again. Doorman store.go:24-26.
    pub refresh_interval: I::Duration,
}

/// The outstanding leases of one resource, at most one per key.
///
/// The allocator uses (tenant, client) as the key. A store never decides
/// anything: it does not read a clock and does not compute an expiry
/// (`docs/design/deviations.md`, D1).
///
/// The trait says nothing about how a store is created, so one that needs
/// arguments can take them. [`MemoryStore`] implements [`Default`].
///
/// Source: Doorman store.go:66-103; resource.go:138 asks for other stores.
/// The contract is checked by `testing::lease_store`.
pub trait LeaseStore<K, Q, I: Timestamp> {
    /// The lease of `key`, expired or not, until it is removed.
    ///
    /// Source: Doorman store.go:76-80 (`Get`, `HasClient`).
    fn get(&self, key: &K) -> Option<&StoredLease<Q, I>>;

    /// Records the lease of `key`, in place of the one it had.
    ///
    /// Source: Doorman store.go:153-167. The caller computes the expiry
    /// (`docs/design/deviations.md`, D1).
    fn assign(&mut self, key: K, lease: StoredLease<Q, I>);

    /// Removes the lease of `key`. Does nothing if there is none.
    ///
    /// Source: Doorman store.go:142-151.
    fn release(&mut self, key: &K);

    /// Removes the leases whose expiry is strictly before `now`, and returns
    /// how many.
    ///
    /// Source: Doorman store.go:169-181.
    fn clean(&mut self, now: I) -> usize;

    /// The capacity granted by all the leases, in units
    /// ([`Quantity::to_units`]).
    ///
    /// Source: Doorman store.go:69-71. Exact, where Doorman adds floating
    /// point numbers (`docs/design/deviations.md`, D5).
    fn sum_has(&self) -> u128;

    /// The capacity asked for by all the leases, in units
    /// ([`Quantity::to_units`]).
    ///
    /// Source: Doorman store.go:73-74; `docs/design/deviations.md`, D5.
    fn sum_wants(&self) -> u128;

    /// The number of leases.
    ///
    /// Source: Doorman store.go:92-93, which counts subclients
    /// (`docs/design/deviations.md`, D13).
    fn len(&self) -> usize;

    /// Whether there is no lease.
    ///
    /// Source: Doorman store.go:92-93, as [`len`](Self::len).
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `f` for every lease, in key order.
    ///
    /// Source: Doorman store.go:98-99 (`Map`), which has no order;
    /// `docs/design/deviations.md`, D16.
    fn for_each(&self, f: &mut dyn FnMut(&K, &StoredLease<Q, I>));
}

/// The default [`LeaseStore`]: a map in memory, with running sums.
///
/// Source: Doorman store.go:105-181 (`leaseStoreImpl`).
#[derive(Clone, Debug)]
pub struct MemoryStore<K, Q, I: Timestamp> {
    leases: BTreeMap<K, StoredLease<Q, I>>,
    // A sum of `u64` counts: 2^64 leases would be needed to overflow it.
    sum_has: u128,
    sum_wants: u128,
}

impl<K, Q, I: Timestamp> MemoryStore<K, Q, I> {
    /// A store with no lease.
    ///
    /// Source: Doorman store.go:113-119.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            leases: BTreeMap::new(),
            sum_has: 0,
            sum_wants: 0,
        }
    }
}

impl<K, Q, I: Timestamp> Default for MemoryStore<K, Q, I> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Id, Q: Quantity, I: Timestamp> LeaseStore<K, Q, I> for MemoryStore<K, Q, I> {
    fn get(&self, key: &K) -> Option<&StoredLease<Q, I>> {
        self.leases.get(key)
    }

    fn assign(&mut self, key: K, lease: StoredLease<Q, I>) {
        self.sum_has += u128::from(lease.has.to_units());
        self.sum_wants += u128::from(lease.wants.to_units());
        if let Some(old) = self.leases.insert(key, lease) {
            self.sum_has -= u128::from(old.has.to_units());
            self.sum_wants -= u128::from(old.wants.to_units());
        }
    }

    fn release(&mut self, key: &K) {
        if let Some(old) = self.leases.remove(key) {
            self.sum_has -= u128::from(old.has.to_units());
            self.sum_wants -= u128::from(old.wants.to_units());
        }
    }

    fn clean(&mut self, now: I) -> usize {
        let before = self.leases.len();
        let (sum_has, sum_wants) = (&mut self.sum_has, &mut self.sum_wants);
        self.leases.retain(|_, lease| {
            let keep = now <= lease.expiry;
            if !keep {
                *sum_has -= u128::from(lease.has.to_units());
                *sum_wants -= u128::from(lease.wants.to_units());
            }
            keep
        });
        before - self.leases.len()
    }

    fn sum_has(&self) -> u128 {
        self.sum_has
    }

    fn sum_wants(&self) -> u128 {
        self.sum_wants
    }

    fn len(&self) -> usize {
        self.leases.len()
    }

    fn for_each(&self, f: &mut dyn FnMut(&K, &StoredLease<Q, I>)) {
        for (key, lease) in &self.leases {
            f(key, lease);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Nanos, NanosDuration};
    use proptest::prelude::*;

    type Store = MemoryStore<u8, u64, Nanos>;

    fn lease(has: u64, wants: u64, expiry: u64) -> StoredLease<u64, Nanos> {
        StoredLease {
            has,
            wants,
            expiry: Nanos(expiry),
            refresh_interval: NanosDuration(1),
        }
    }

    #[test]
    fn an_assigned_lease_is_found_and_counted() {
        let mut store = Store::default();
        assert!(store.is_empty());
        store.assign(1, lease(10, 20, 100));
        store.assign(2, lease(5, 5, 100));
        assert_eq!(store.get(&1), Some(&lease(10, 20, 100)));
        assert_eq!(store.get(&3), None);
        assert_eq!(
            (store.sum_has(), store.sum_wants(), store.len()),
            (15, 25, 2)
        );
    }

    #[test]
    fn assigning_again_replaces_the_lease() {
        let mut store = Store::new();
        store.assign(1, lease(10, 20, 100));
        store.assign(1, lease(3, 4, 200));
        assert_eq!(store.get(&1), Some(&lease(3, 4, 200)));
        assert_eq!((store.sum_has(), store.sum_wants(), store.len()), (3, 4, 1));
    }

    #[test]
    fn a_released_lease_is_gone_and_an_unknown_key_is_ignored() {
        let mut store = Store::new();
        store.assign(1, lease(10, 20, 100));
        store.release(&2);
        assert_eq!(
            (store.sum_has(), store.sum_wants(), store.len()),
            (10, 20, 1)
        );
        store.release(&1);
        assert_eq!(store.get(&1), None);
        assert_eq!((store.sum_has(), store.sum_wants(), store.len()), (0, 0, 0));
    }

    #[test]
    fn a_lease_is_kept_at_its_expiry_and_removed_just_after() {
        let mut store = Store::new();
        store.assign(1, lease(10, 20, 100));
        store.assign(2, lease(1, 2, 101));
        assert_eq!(store.clean(Nanos(100)), 0);
        assert_eq!(store.len(), 2);
        assert_eq!(store.clean(Nanos(101)), 1);
        assert_eq!(store.get(&1), None);
        assert_eq!((store.sum_has(), store.sum_wants(), store.len()), (1, 2, 1));
    }

    #[derive(Clone, Debug)]
    enum Op {
        Assign(u8, StoredLease<u64, Nanos>),
        Release(u8),
        Clean(u64),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            3 => (0..8_u8, any::<u64>(), any::<u64>(), 0..50_u64)
                .prop_map(|(key, has, wants, expiry)| Op::Assign(key, lease(has, wants, expiry))),
            1 => (0..8_u8).prop_map(Op::Release),
            1 => (0..50_u64).prop_map(Op::Clean),
        ]
    }

    proptest! {
        #[test]
        fn the_sums_equal_the_content(ops in prop::collection::vec(op(), 0..60)) {
            let mut store = Store::new();
            for op in ops {
                match op {
                    Op::Assign(key, lease) => store.assign(key, lease),
                    Op::Release(key) => store.release(&key),
                    Op::Clean(now) => {
                        store.clean(Nanos(now));
                    }
                }
                let (mut has, mut wants, mut keys) = (0, 0, Vec::new());
                store.for_each(&mut |key, lease| {
                    has += u128::from(lease.has);
                    wants += u128::from(lease.wants);
                    keys.push(*key);
                });
                prop_assert_eq!(store.sum_has(), has);
                prop_assert_eq!(store.sum_wants(), wants);
                prop_assert_eq!(store.len(), keys.len());
                prop_assert!(keys.is_sorted_by(|a, b| a < b));
            }
        }
    }
}
