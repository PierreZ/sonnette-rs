//! Conformance suites: one per trait, for any implementation of it.
//!
//! Those of the traits of `sonnette-core` are here too.
//!
//! Source: `docs/design/api.md`, "Conformance suites".

use crate::core::{LeaseChange, SavedLease};
use crate::{Duration, Id, LeaseStorage, Loaded, Owned, Quantity, Saved};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::num::NonZeroU64;
use std::pin::pin;
use std::task::Poll;

pub use sonnette_core::testing::*;

/// The contract of [`LeaseStorage`], for the storages that `new_storage` creates:
/// each one is empty, and nobody else uses it.
///
/// Run it on your own runtime, against a database that works: an error of the
/// storage fails the suite. The arguments are two resources and two (tenant, client)
/// pairs, in each case different ones.
///
/// It cannot see everything. Whether a save is one transaction, and whether an old
/// one can be written late by the database, is for you to know.
///
/// ```
/// # fn on_your_runtime(_: impl Future<Output = ()>) {}
/// use sonnette::{MemoryStorage, testing};
///
/// let storage = async || MemoryStorage::<u64, &str, &str>::new();
/// let clients = [("shop", 1), ("blog", 1)];
/// on_your_runtime(testing::lease_storage(storage, ["writes", "bytes"], clients));
/// ```
///
/// Source: `docs/design/failover.md`, "Stored leases"; `docs/design/deviations.md`,
/// D33.
///
/// # Panics
///
/// When a storage breaks the contract.
pub async fn lease_storage<C, T, R, Q, D, S>(
    new_storage: impl AsyncFn() -> S,
    resources: [R; 2],
    clients: [(T, C); 2],
) where
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    D: Duration,
    S: LeaseStorage<C, T, R, Q, D, Error: Debug>,
{
    assert_ne!(resources[0], resources[1], "the resources must differ");
    assert_ne!(clients[0], clients[1], "the clients must differ");
    let new = async || Checked {
        storage: new_storage().await,
        resources: resources.clone(),
        clients: clients.clone(),
        content: BTreeMap::new(),
    };
    new().await.what_is_saved_is_loaded().await;
    new().await.a_load_takes_over().await;
    new().await.a_group_is_loaded_as_a_whole().await;
    new().await.an_older_list_is_refused().await;
    new().await.the_longest_validity_stays().await;
    new().await.a_dropped_save_is_not_written_later().await;
}

type Content<C, T, Q, D> = (Vec<SavedLease<C, T, Q, D>>, bool);

/// A storage, with what it must have.
struct Checked<C, T, R, Q, D, S> {
    storage: S,
    resources: [R; 2],
    clients: [(T, C); 2],
    /// The leases of each resource, and whether it is complete.
    content: BTreeMap<R, Content<C, T, Q, D>>,
}

impl<C, T, R, Q, D, S> Checked<C, T, R, Q, D, S>
where
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    D: Duration,
    S: LeaseStorage<C, T, R, Q, D, Error: Debug>,
{
    fn lease(&self, client: usize, has: u64) -> SavedLease<C, T, Q, D> {
        let (tenant, client) = self.clients[client].clone();
        SavedLease {
            tenant,
            client,
            has: Q::from_units_saturating(has.into()),
            wants: Q::from_units_saturating(u128::from(has) + 1),
            clients: NonZeroU64::MIN.saturating_add(has),
            lease_length: D::from_nanos(60_000_000_000 + u128::from(has)),
        }
    }

    fn set(&self, resource: usize, client: usize, has: u64) -> LeaseChange<C, T, R, Q, D> {
        LeaseChange::Set {
            resource: self.resources[resource].clone(),
            lease: self.lease(client, has),
        }
    }

    fn gone(&self, resource: usize, client: usize) -> LeaseChange<C, T, R, Q, D> {
        let (tenant, client) = self.clients[client].clone();
        LeaseChange::Gone {
            resource: self.resources[resource].clone(),
            tenant,
            client,
        }
    }

    fn name(&self, resource: usize) -> R {
        self.resources[resource].clone()
    }

    fn owned(&self, resource: usize, term: u64) -> Owned<R> {
        Owned {
            resource: self.name(resource),
            term,
        }
    }

    /// Takes `resources` over, checks their content, and returns the term.
    #[track_caller]
    fn check(&self, resources: &[R], loaded: Loaded<C, T, R, Q, D>) -> u64 {
        let (term, mut leases, complete) = match loaded {
            Loaded::Leases {
                term,
                leases,
                complete,
                ..
            } => (term, leases, complete),
            Loaded::StartEmpty { term: Some(term) } => (term, Vec::new(), false),
            other => panic!("a load of {resources:?} did not take them over: {other:?}"),
        };
        let mut expected = Vec::new();
        let mut all_complete = true;
        for resource in resources {
            let content = self.content.get(resource);
            for lease in content.iter().flat_map(|(leases, _)| leases) {
                expected.push((resource.clone(), lease.clone()));
            }
            all_complete &= content.is_some_and(|(_, complete)| *complete);
        }
        let order = |it: &(R, SavedLease<C, T, Q, D>)| {
            let (resource, lease) = it;
            (resource.clone(), lease.tenant.clone(), lease.client.clone())
        };
        leases.sort_by_key(order);
        expected.sort_by_key(order);
        assert_eq!(leases, expected, "the leases of {resources:?}");
        assert_eq!(complete, all_complete, "whether {resources:?} are complete");
        term
    }

    async fn load(&self, resources: &[R], version: u64) -> u64 {
        let loaded = self.storage.load(resources, version, D::ZERO).await;
        self.check(resources, loaded.expect("a load must work"))
    }

    async fn save(&self, owned: &[Owned<R>], changes: &[LeaseChange<C, T, R, Q, D>]) {
        // The same changes two times are the same as one time.
        for _ in 0..2 {
            let saved = self.storage.save(owned, changes).await;
            let saved = saved.expect("a save must work");
            assert_eq!(saved, Saved::Done, "a save by the owner of {owned:?}");
        }
    }

    /// Checks that a save under an old term says what is lost.
    async fn save_lost(
        &self,
        owned: &[Owned<R>],
        changes: &[LeaseChange<C, T, R, Q, D>],
        lost: &R,
    ) {
        let saved = self.storage.save(owned, changes).await;
        let saved = saved.expect("a save must work");
        let expected = Saved::NotOwner(vec![lost.clone()]);
        assert_eq!(saved, expected, "a save under {owned:?}");
    }

    async fn what_is_saved_is_loaded(mut self) {
        let [r, s] = self.resources.clone();
        let mut term = self.load(std::slice::from_ref(&r), 0).await;
        let other = self.load(std::slice::from_ref(&s), 0).await;
        let both = [self.owned(0, term), self.owned(1, other)];
        let changes = [
            self.set(0, 0, 10),
            self.set(0, 1, 20),
            LeaseChange::Learned {
                resource: r.clone(),
            },
            self.set(1, 0, 30),
        ];
        self.save(&both, &changes).await;
        let leases = vec![self.lease(0, 10), self.lease(1, 20)];
        self.content.insert(r.clone(), (leases, true));
        let leases = vec![self.lease(0, 30)];
        self.content.insert(s.clone(), (leases, false));

        // Each kind of change, on one resource. The other one stays.
        let steps = [
            (
                vec![self.set(0, 0, 0), self.gone(0, 1)],
                (vec![self.lease(0, 0)], true),
            ),
            (
                vec![LeaseChange::Learning {
                    resource: r.clone(),
                }],
                (vec![self.lease(0, 0)], false),
            ),
            (
                // One that is not there may be gone too.
                vec![
                    self.gone(0, 1),
                    LeaseChange::Learned {
                        resource: r.clone(),
                    },
                ],
                (vec![self.lease(0, 0)], true),
            ),
            (
                vec![
                    LeaseChange::Cleared {
                        resource: r.clone(),
                    },
                    self.set(0, 1, 5),
                ],
                (vec![self.lease(1, 5)], false),
            ),
        ];
        for (changes, content) in steps {
            term = self.load(std::slice::from_ref(&r), 0).await;
            self.save(&[self.owned(0, term)], &changes).await;
            self.content.insert(r.clone(), content);
        }
        self.load(std::slice::from_ref(&r), 0).await;
        self.load(std::slice::from_ref(&s), 0).await;
    }

    async fn a_load_takes_over(mut self) {
        let [r, s] = self.resources.clone();
        let first = self.load(std::slice::from_ref(&r), 0).await;
        let other = self.load(std::slice::from_ref(&s), 0).await;
        self.save(&[self.owned(0, first)], &[self.set(0, 0, 10)])
            .await;
        self.content
            .insert(r.clone(), (vec![self.lease(0, 10)], false));

        let second = self.load(std::slice::from_ref(&r), 0).await;
        assert!(second > first, "the term {second} came after {first}");
        // The earlier owner finds out, with and without a change.
        let old = self.owned(0, first);
        self.save_lost(std::slice::from_ref(&old), &[], &r).await;
        let changes = [
            self.set(0, 0, 20),
            self.set(0, 1, 20),
            LeaseChange::Learned {
                resource: r.clone(),
            },
        ];
        self.save_lost(std::slice::from_ref(&old), &changes, &r)
            .await;
        // And it still owns the other one.
        let both = [old, self.owned(1, other)];
        self.save_lost(&both, &[], &r).await;
        self.save_lost(&both, &[self.set(0, 0, 20)], &r).await;
        self.save(&[self.owned(1, other)], &[self.set(1, 0, 30)])
            .await;
        self.content
            .insert(s.clone(), (vec![self.lease(0, 30)], false));

        self.save(&[self.owned(0, second)], &[]).await;
        self.save(&[self.owned(0, second)], &[self.gone(0, 0)])
            .await;
        self.content.insert(r.clone(), (Vec::new(), false));
        let third = self.load(std::slice::from_ref(&r), 0).await;
        assert!(third > second, "the term {third} came after {second}");
        self.load(std::slice::from_ref(&s), 0).await;
    }

    async fn a_group_is_loaded_as_a_whole(mut self) {
        let [r, s] = self.resources.clone();
        let alone = self.load(std::slice::from_ref(&r), 0).await;
        let changes = [
            self.set(0, 0, 10),
            LeaseChange::Learned {
                resource: r.clone(),
            },
        ];
        self.save(&[self.owned(0, alone)], &changes).await;
        self.content
            .insert(r.clone(), (vec![self.lease(0, 10)], true));

        let group = [r.clone(), s.clone()];
        // One of them has never been complete.
        let term = self.load(&group, 0).await;
        self.save_lost(&[self.owned(0, alone)], &[], &r).await;
        let owned = [self.owned(0, term), self.owned(1, term)];
        let changes = [
            self.set(1, 1, 7),
            LeaseChange::Learned {
                resource: s.clone(),
            },
        ];
        self.save(&owned, &changes).await;
        self.content
            .insert(s.clone(), (vec![self.lease(1, 7)], true));
        let next = self.load(&group, 0).await;
        assert!(next > term, "the term {next} came after {term}");
        for old in owned {
            let lost = old.resource.clone();
            self.save_lost(&[old], &[], &lost).await;
        }
    }

    async fn an_older_list_is_refused(self) {
        let [r, s] = self.resources.clone();
        self.load(std::slice::from_ref(&r), 2).await;
        let term = self.load(std::slice::from_ref(&r), 2).await;
        for resources in [vec![r.clone()], vec![s.clone(), r.clone()]] {
            let loaded = self.storage.load(&resources, 1, D::ZERO).await;
            let is_refused = matches!(loaded, Err(_) | Ok(Loaded::NotYet));
            assert!(is_refused, "a load with an older list: {loaded:?}");
        }
        // It changed nothing.
        self.save(&[self.owned(0, term)], &[]).await;
        self.load(std::slice::from_ref(&r), 3).await;
    }

    /// Loads `resources`, and checks which validity comes back.
    async fn load_validity(&self, resources: &[R], seconds: u64, expected: u64) {
        let nanos = |seconds: u64| D::from_nanos(u128::from(seconds) * 1_000_000_000);
        let loaded = self.storage.load(resources, 0, nanos(seconds)).await;
        match loaded.expect("a load must work") {
            Loaded::Leases { check_validity, .. } => {
                assert_eq!(
                    check_validity,
                    nanos(expected),
                    "the longest check validity of {resources:?}"
                );
            }
            // It returns none, and the allocator uses its own.
            Loaded::StartEmpty { term: Some(_) } => {}
            other @ (Loaded::StartEmpty { term: None } | Loaded::NotYet) => {
                panic!("a load of {resources:?} did not take them over: {other:?}")
            }
        }
    }

    async fn the_longest_validity_stays(self) {
        let [r, s] = self.resources.clone();
        self.load_validity(std::slice::from_ref(&r), 0, 0).await;
        self.load_validity(std::slice::from_ref(&r), 3, 3).await;
        self.load_validity(std::slice::from_ref(&r), 1, 3).await;
        self.load_validity(std::slice::from_ref(&s), 2, 2).await;
        // An owner of the group may have been that of any of them.
        self.load_validity(&[r.clone(), s.clone()], 0, 3).await;
        self.load_validity(&[r.clone(), s.clone()], 5, 5).await;
        self.load_validity(std::slice::from_ref(&r), 0, 5).await;
        self.load_validity(std::slice::from_ref(&s), 0, 5).await;
    }

    async fn a_dropped_save_is_not_written_later(mut self) {
        let r = self.name(0);
        let term = self.load(std::slice::from_ref(&r), 0).await;
        let owned = [self.owned(0, term)];
        let old = [self.set(0, 0, 10)];
        {
            let mut save = pin!(self.storage.save(&owned, &old));
            std::future::poll_fn(|context| {
                let _ = save.as_mut().poll(context);
                Poll::Ready(())
            })
            .await;
        }
        // Once: a second one would hide it.
        let saved = self.storage.save(&owned, &[self.set(0, 0, 20)]).await;
        assert_eq!(saved.expect("a save must work"), Saved::Done);
        self.content
            .insert(r.clone(), (vec![self.lease(0, 20)], false));
        self.load(std::slice::from_ref(&r), 0).await;
        self.load(std::slice::from_ref(&r), 0).await;
    }
}
