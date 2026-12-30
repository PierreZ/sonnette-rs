//! The leases of one resource, in the memory of the allocator.

use crate::{Id, Quantity, Timestamp};
use core::num::NonZeroU64;
use std::collections::BTreeMap;

/// A lease as the allocator records it.
///
/// Source: Doorman store.go:20-36.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredLease<Q, I: Timestamp> {
    /// The capacity granted. Doorman store.go:28-29.
    pub has: Q,
    /// The capacity asked for. Doorman store.go:31-32.
    pub wants: Q,
    /// How many clients the lease stands for: 1 for a client. Doorman
    /// store.go:34-35 (`Subclients`); `docs/design/tree.md`.
    pub clients: NonZeroU64,
    /// The last point at which the lease is valid, on the clock of the
    /// allocator. Doorman store.go:21-22.
    pub expiry: I,
    /// How often the client should ask again. Doorman store.go:24-26.
    pub refresh_interval: I::Duration,
}

/// The outstanding leases of one resource, at most one per key, with their
/// running sum. The key is (tenant, client).
///
/// It never decides anything: it does not read a clock and does not compute an
/// expiry (`docs/design/deviations.md`, D1).
///
/// Source: Doorman store.go:66-181 (`LeaseStore`, `leaseStoreImpl`). It is no
/// trait: `docs/design/deviations.md`, D33.
#[derive(Clone, Debug)]
pub(crate) struct Books<K, Q, I: Timestamp> {
    leases: BTreeMap<K, Entry<Q, I>>,
    // A sum of `u64` counts: 2^64 leases would be needed to overflow it.
    sum_has: u128,
    /// How many clients the leases stand for.
    sum_clients: u128,
}

#[derive(Clone, Copy, Debug)]
struct Entry<Q, I: Timestamp> {
    lease: StoredLease<Q, I>,
    /// The length in the last [`SavedLease`](crate::SavedLease) of this one:
    /// at least the length of each grant since.
    saved_length: I::Duration,
}

impl<K: Id, Q: Quantity, I: Timestamp> Books<K, Q, I> {
    /// Books with no lease. Doorman store.go:113-119.
    pub(crate) const fn new() -> Self {
        Self {
            leases: BTreeMap::new(),
            sum_has: 0,
            sum_clients: 0,
        }
    }

    /// The lease of `key`, expired or not, until it is removed. Doorman
    /// store.go:76-80 (`Get`, `HasClient`).
    pub(crate) fn get(&self, key: &K) -> Option<&StoredLease<Q, I>> {
        self.leases.get(key).map(|entry| &entry.lease)
    }

    /// Records the lease of `key`, which lasts `length`, in place of the one it
    /// had. Doorman store.go:153-167.
    ///
    /// Returns whether what is saved of the lease has to change
    /// (`docs/design/failover.md`, "What is saved"). The expiry is not part of
    /// it, and a saved length may be too long, never too short.
    pub(crate) fn assign(&mut self, key: K, lease: StoredLease<Q, I>, length: I::Duration) -> bool {
        let same = |old: &&Entry<Q, I>| {
            let old = (old.lease.has, old.lease.wants, old.lease.clients);
            old == (lease.has, lease.wants, lease.clients)
        };
        let known = self.leases.get(&key).filter(same);
        let kept = known
            .map(|old| old.saved_length)
            .filter(|saved| length <= *saved);
        self.sum_has += u128::from(lease.has.to_units());
        self.sum_clients += u128::from(lease.clients.get());
        let saved_length = kept.unwrap_or(length);
        let entry = Entry {
            lease,
            saved_length,
        };
        if let Some(old) = self.leases.insert(key, entry) {
            self.forget(&old.lease);
        }
        kept.is_none()
    }

    /// Removes the lease of `key`, and returns whether there was one. Doorman
    /// store.go:142-151.
    pub(crate) fn release(&mut self, key: &K) -> bool {
        let old = self.leases.remove(key);
        if let Some(old) = &old {
            self.forget(&old.lease);
        }
        old.is_some()
    }

    /// Removes the leases whose expiry is strictly before `now`, and gives
    /// their keys to `gone`, in order. Doorman store.go:169-181.
    pub(crate) fn clean(&mut self, now: I, mut gone: impl FnMut(K)) {
        let expired = self.leases.extract_if(.., |_, it| it.lease.expiry < now);
        for (key, old) in expired {
            self.sum_has -= u128::from(old.lease.has.to_units());
            self.sum_clients -= u128::from(old.lease.clients.get());
            gone(key);
        }
    }

    /// The capacity granted by all the leases, in units
    /// ([`Quantity::to_units`]). Doorman store.go:69-71. Exact, where Doorman
    /// adds floating point numbers (`docs/design/deviations.md`, D5).
    pub(crate) fn sum_has(&self) -> u128 {
        self.sum_has
    }

    /// How many clients all the leases stand for. Doorman store.go:92-93
    /// (`Count`, the sum of the subclients).
    pub(crate) fn sum_clients(&self) -> u128 {
        self.sum_clients
    }

    /// The number of leases.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.leases.len()
    }

    /// Every lease, in key order. Doorman store.go:98-99 (`Map`), which has no
    /// order; `docs/design/deviations.md`, D16.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&K, &StoredLease<Q, I>)> {
        self.leases.iter().map(|(key, entry)| (key, &entry.lease))
    }

    /// Takes a lease that is gone out of the sum.
    fn forget(&mut self, old: &StoredLease<Q, I>) {
        self.sum_has -= u128::from(old.has.to_units());
        self.sum_clients -= u128::from(old.clients.get());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Nanos, NanosDuration};
    use proptest::prelude::*;

    type Tested = Books<u8, u64, Nanos>;

    const LENGTH: NanosDuration = NanosDuration(60);

    /// How many leases `clean` removed.
    fn clean(books: &mut Tested, now: u64) -> usize {
        let mut gone = 0;
        books.clean(Nanos(now), |_| gone += 1);
        gone
    }

    fn lease(has: u64, wants: u64, expiry: u64) -> StoredLease<u64, Nanos> {
        StoredLease {
            has,
            wants,
            clients: NonZeroU64::MIN,
            expiry: Nanos(expiry),
            refresh_interval: NanosDuration(1),
        }
    }

    #[test]
    fn an_assigned_lease_is_found_and_counted() {
        let mut books = Tested::new();
        books.assign(1, lease(10, 20, 100), LENGTH);
        books.assign(2, lease(5, 5, 100), LENGTH);
        assert_eq!(books.get(&1), Some(&lease(10, 20, 100)));
        assert_eq!(books.get(&3), None);
        assert_eq!((books.sum_has(), books.len()), (15, 2));
    }

    #[test]
    fn assigning_again_replaces_the_lease() {
        let mut books = Tested::new();
        books.assign(1, lease(10, 20, 100), LENGTH);
        books.assign(1, lease(3, 4, 200), LENGTH);
        assert_eq!(books.get(&1), Some(&lease(3, 4, 200)));
        assert_eq!((books.sum_has(), books.len()), (3, 1));
    }

    #[test]
    fn a_released_lease_is_gone_and_an_unknown_key_is_ignored() {
        let mut books = Tested::new();
        books.assign(1, lease(10, 20, 100), LENGTH);
        books.release(&2);
        assert_eq!((books.sum_has(), books.len()), (10, 1));
        books.release(&1);
        assert_eq!(books.get(&1), None);
        assert_eq!((books.sum_has(), books.len()), (0, 0));
    }

    #[test]
    fn a_lease_is_kept_at_its_expiry_and_removed_just_after() {
        let mut books = Tested::new();
        books.assign(1, lease(10, 20, 100), LENGTH);
        books.assign(2, lease(1, 2, 101), LENGTH);
        assert_eq!(clean(&mut books, 100), 0);
        assert_eq!(books.len(), 2);
        assert_eq!(clean(&mut books, 101), 1);
        assert_eq!(books.get(&1), None);
        assert_eq!((books.sum_has(), books.len()), (1, 1));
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

    /// What a program saves: `docs/design/failover.md`, "What is saved".
    #[test]
    fn only_what_is_saved_of_a_lease_is_a_change() {
        let mut books = Tested::new();
        let lengths = |length| NanosDuration(length);
        assert!(books.assign(1, lease(10, 20, 100), lengths(60)));
        assert!(!books.assign(1, lease(10, 20, 110), lengths(60)));
        // The saved length is a bound: it may be too long, not too short.
        assert!(!books.assign(1, lease(10, 20, 90), lengths(30)));
        assert!(!books.assign(1, lease(10, 20, 130), lengths(60)));
        assert!(books.assign(1, lease(10, 20, 200), lengths(61)));
        assert!(books.assign(1, lease(10, 21, 200), lengths(30)));
        assert!(books.assign(1, lease(11, 21, 200), lengths(30)));
        assert!(books.assign(1, lease(11, 21, 200), lengths(31)));
        let two = StoredLease {
            clients: NonZeroU64::MIN.saturating_add(1),
            ..lease(11, 21, 200)
        };
        assert!(books.assign(1, two, lengths(31)));
        books.release(&1);
        assert!(books.assign(1, two, lengths(31)));
    }

    proptest! {
        #[test]
        fn the_sum_equals_the_content(ops in prop::collection::vec(op(), 0..60)) {
            let mut books = Tested::new();
            for op in ops {
                match op {
                    Op::Assign(key, lease) => {
                        books.assign(key, lease, LENGTH);
                    }
                    Op::Release(key) => {
                        books.release(&key);
                    }
                    Op::Clean(now) => {
                        let expired = books.iter().filter(|(_, it)| it.expiry < Nanos(now));
                        let expired: Vec<_> = expired.map(|(key, _)| *key).collect();
                        let mut gone = Vec::new();
                        books.clean(Nanos(now), |key| gone.push(key));
                        prop_assert_eq!(gone, expired);
                    }
                }
                let has: u128 = books.iter().map(|(_, it)| u128::from(it.has)).sum();
                prop_assert_eq!(books.sum_has(), has);
                let clients: u128 = books.iter().map(|(_, it)| u128::from(it.clients.get())).sum();
                prop_assert_eq!(books.sum_clients(), clients);
                prop_assert_eq!(books.len(), books.iter().count());
                prop_assert!(books.iter().map(|(key, _)| *key).is_sorted_by(|a, b| a < b));
            }
        }
    }
}
