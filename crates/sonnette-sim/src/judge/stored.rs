//! What the storage can have, as the stream shows it
//! (`docs/design/failover.md`, "Stored leases").

use std::collections::{BTreeMap, BTreeSet};

use crate::event::{AllocatorId, ClientId, Event, Key, ResourceId, SaveOutcome, What};

/// What the storage can have of one lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lease {
    /// This much.
    Booked(u64),
    /// Nothing, because it expired in the books of the owner.
    Expired,
    /// Nothing, because the client gave it back, or never had one.
    None,
}

/// What came with a load of one resource.
#[derive(Debug, Default)]
pub(super) struct Loaded {
    /// The leases that are not what an owner has decided at its last answer or
    /// later, and what the load says of them.
    pub(super) wrong: Vec<(Key, Option<u64>)>,
    /// The leases that the new owner does not know, and that their clients did
    /// not give back: it can grant their capacity to others.
    pub(super) unknown: Vec<Key>,
}

/// Follows the leases of the owner of each resource from one load to the next.
///
/// An answer leaves only after everything behind it is saved. So the storage has
/// the books of the owner as they were at its last answer, or later: whether a
/// save that failed or was cut off was written, nobody knows.
///
/// Without a storage nothing is loaded, and it stays empty.
#[derive(Default)]
pub(super) struct Stored {
    /// Who took over each resource last, and its term.
    holders: BTreeMap<ResourceId, (AllocatorId, u64)>,
    /// The resources whose owner still serves them. After a restart it does not
    /// before the next load.
    served: BTreeSet<ResourceId>,
    /// What the storage can have. A key without an entry has no lease.
    leases: BTreeMap<Key, Vec<Lease>>,
    /// The resources in the last answer to each request that has not left yet.
    decided: BTreeMap<(AllocatorId, ClientId, u64), BTreeSet<ResourceId>>,
    /// The leases of a load that is not over.
    loading: BTreeMap<Key, u64>,
    /// When each running save of an allocator started.
    saving: BTreeMap<AllocatorId, u64>,
    /// The books that the storage has of each resource are those of this moment or
    /// later.
    saved: BTreeMap<ResourceId, u64>,
}

impl Stored {
    pub(super) fn holds(&self, allocator: AllocatorId, resource: ResourceId) -> bool {
        let holder = self.holders.get(&resource);
        holder.is_some_and(|(holder, _)| *holder == allocator)
    }

    /// Whether another allocator has taken over the resource since this one did.
    pub(super) fn is_replaced(&self, allocator: AllocatorId, resource: ResourceId) -> bool {
        let holder = self.holders.get(&resource);
        holder.is_some_and(|(holder, _)| *holder != allocator)
    }

    /// See [`Self::saved`].
    pub(super) fn saved_at(&self, resource: ResourceId) -> Option<u64> {
        self.saved.get(&resource).copied()
    }

    /// Returns what came with a load, at the end of one.
    pub(super) fn follow(&mut self, event: &Event) -> Option<Loaded> {
        match event.what {
            What::AllocatorBooted { allocator } | What::AllocatorStopped { allocator } => {
                self.decided.retain(|(it, _, _), _| *it != allocator);
                self.saving.remove(&allocator);
                let holders = &self.holders;
                self.served.retain(|it| holders[it].0 != allocator);
            }
            What::Granted {
                allocator,
                key,
                seq,
                capacity,
                ..
            } => {
                if self.holds(allocator, key.resource) {
                    self.decide(key, Lease::Booked(capacity));
                    let decided = self.decided.entry((allocator, key.client, seq));
                    decided.or_default().insert(key.resource);
                }
            }
            What::Freed {
                allocator,
                key,
                released,
                ..
            } => {
                if self.holds(allocator, key.resource) {
                    self.decide(
                        key,
                        if released {
                            Lease::None
                        } else {
                            Lease::Expired
                        },
                    );
                }
            }
            What::ResponseSent {
                allocator,
                client,
                seq,
            } => {
                let decided = self.decided.remove(&(allocator, client, seq));
                let resources = decided.unwrap_or_default();
                for (key, leases) in &mut self.leases {
                    if resources.contains(&key.resource)
                        && self.holders[&key.resource].0 == allocator
                    {
                        leases.drain(..leases.len() - 1);
                    }
                }
            }
            What::ResponseWithheld {
                allocator,
                client,
                seq,
            } => _ = self.decided.remove(&(allocator, client, seq)),
            // It can say nothing more about it.
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                if self.holds(allocator, resource) {
                    self.served.remove(&resource);
                }
                for ((by, _, _), resources) in &mut self.decided {
                    if *by == allocator {
                        resources.remove(&resource);
                    }
                }
            }
            What::SaveStarted { allocator } => _ = self.saving.insert(allocator, event.at),
            What::SaveEnded { allocator, outcome } => {
                let started = self.saving.remove(&allocator);
                if let Some(started) = started.filter(|_| outcome == SaveOutcome::Saved) {
                    let served = self.served.iter();
                    let served = served.filter(|it| self.holders[it].0 == allocator);
                    self.saved.extend(served.map(|it| (*it, started)));
                }
            }
            What::LeaseLoaded { key, capacity, .. } => _ = self.loading.insert(key, capacity),
            What::ResourceLoaded {
                allocator,
                resource,
                term,
                ..
            } => {
                if self.holders.get(&resource).is_some_and(|it| it.1 > term) {
                    // Another one took over while this load was on its way back.
                    self.loading.retain(|key, _| key.resource != resource);
                    return None;
                }
                self.holders.insert(resource, (allocator, term));
                self.served.insert(resource);
                return Some(self.loaded(resource));
            }
            _ => {}
        }
        None
    }

    fn decide(&mut self, key: Key, lease: Lease) {
        // The storage may still have nothing.
        let leases = self.leases.entry(key).or_insert_with(|| vec![Lease::None]);
        leases.push(lease);
    }

    fn loaded(&mut self, resource: ResourceId) -> Loaded {
        let is_this = |key: &Key| key.resource == resource;
        let new: BTreeMap<_, _> = self.loading.extract_if(.., |key, _| is_this(key)).collect();
        let old: BTreeMap<_, _> = self.leases.extract_if(.., |key, _| is_this(key)).collect();
        let mut loaded = Loaded::default();
        for key in new.keys().chain(old.keys()).collect::<BTreeSet<_>>() {
            let (has, can_be) = (new.get(key).copied(), old.get(key));
            let can_be = can_be.map_or(&[Lease::None][..], Vec::as_slice);
            let is_known = match has {
                Some(has) => can_be.contains(&Lease::Booked(has)),
                None => can_be.iter().any(|it| !matches!(it, Lease::Booked(_))),
            };
            if !is_known {
                loaded.wrong.push((*key, has));
            }
            if has.is_none() && !can_be.contains(&Lease::None) {
                loaded.unknown.push(*key);
            }
        }
        let new = new.into_iter();
        self.leases
            .extend(new.map(|(key, has)| (key, vec![Lease::Booked(has)])));
        loaded
    }
}
