//! A storage in memory, for tests and examples.

use super::{LeaseStorage, Loaded, Owned, Saved};
use crate::core::{LeaseChange, SavedLease};
use crate::{Duration, Id, NanosDuration, Quantity};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A [`LeaseStorage`] in the memory of the process. A clone is the same storage,
/// so it can outlive an allocator.
///
/// It is for tests and examples, and shows what an implementation has to do. It
/// protects nothing: when the process ends, so does the storage.
///
/// Source: `docs/design/deviations.md`, D33.
#[derive(Debug)]
pub struct MemoryStorage<C, T, R, Q = u64, D = NanosDuration> {
    records: Arc<Shared<C, T, R, Q, D>>,
}

type Shared<C, T, R, Q, D> = Mutex<Records<C, T, R, Q, D>>;
type Records<C, T, R, Q, D> = BTreeMap<R, Record<C, T, Q, D>>;

#[derive(Debug)]
struct Record<C, T, Q, D> {
    term: u64,
    /// The highest version of a load.
    version: u64,
    /// The longest one of a load.
    check_validity: D,
    complete: bool,
    leases: BTreeMap<(T, C), SavedLease<C, T, Q, D>>,
}

impl<C, T, Q, D: Duration> Record<C, T, Q, D> {
    fn new() -> Self {
        Self {
            term: 0,
            version: 0,
            check_validity: D::ZERO,
            complete: false,
            leases: BTreeMap::new(),
        }
    }
}

impl<C, T, R, Q, D> Clone for MemoryStorage<C, T, R, Q, D> {
    fn clone(&self) -> Self {
        Self {
            records: Arc::clone(&self.records),
        }
    }
}

impl<C, T, R, Q, D> Default for MemoryStorage<C, T, R, Q, D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C, T, R, Q, D> MemoryStorage<C, T, R, Q, D> {
    /// An empty storage.
    ///
    /// Source: `docs/design/deviations.md`, D33.
    #[must_use]
    pub fn new() -> Self {
        Self {
            records: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Records<C, T, R, Q, D>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<C: Id, T: Id, R: Id, Q: Quantity, D: Duration> MemoryStorage<C, T, R, Q, D> {
    /// The saved leases of a resource, in the order of the tenants and then of the
    /// clients. It takes nothing over.
    ///
    /// Source: `docs/design/deviations.md`, D16 and D33.
    #[must_use]
    pub fn leases(&self, resource: &R) -> Vec<SavedLease<C, T, Q, D>> {
        let records = self.lock();
        let record = records.get(resource);
        record.map_or_else(Vec::new, |it| it.leases.values().cloned().collect())
    }

    fn take_over(
        &self,
        resources: &[R],
        version: u64,
        mut check_validity: D,
    ) -> Loaded<C, T, R, Q, D> {
        let mut records = self.lock();
        let known = || resources.iter().filter_map(|it| records.get(it));
        if known().any(|record| record.version > version) {
            return Loaded::NotYet;
        }
        let term = 1 + known().map(|record| record.term).max().unwrap_or(0);
        for record in known() {
            check_validity = check_validity.max(record.check_validity);
        }
        let mut leases = Vec::new();
        let mut complete = true;
        for resource in resources {
            let record = records.entry(resource.clone()).or_insert_with(Record::new);
            record.term = term;
            record.version = version;
            record.check_validity = check_validity;
            complete &= record.complete;
            let saved = record.leases.values().cloned();
            leases.extend(saved.map(|lease| (resource.clone(), lease)));
        }
        Loaded::Leases {
            term,
            leases,
            complete,
            check_validity,
        }
    }

    fn write(&self, owned: &[Owned<R>], changes: &[LeaseChange<C, T, R, Q, D>]) -> Saved<R> {
        let mut records = self.lock();
        let lost = owned.iter().filter(|owned| {
            let record = records.get(&owned.resource);
            record.map(|record| record.term) != Some(owned.term)
        });
        let lost: Vec<R> = lost.map(|owned| owned.resource.clone()).collect();
        if !lost.is_empty() {
            return Saved::NotOwner(lost);
        }
        for change in changes {
            let Some(record) = records.get_mut(change.resource()) else {
                continue;
            };
            match change {
                LeaseChange::Set { lease, .. } => {
                    let key = (lease.tenant.clone(), lease.client.clone());
                    record.leases.insert(key, lease.clone());
                }
                LeaseChange::Gone { tenant, client, .. } => {
                    record.leases.remove(&(tenant.clone(), client.clone()));
                }
                LeaseChange::Cleared { .. } => {
                    record.leases.clear();
                    record.complete = false;
                }
                LeaseChange::Learning { .. } => record.complete = false,
                LeaseChange::Learned { .. } => record.complete = true,
            }
        }
        Saved::Done
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "a real storage waits, and is written like this"
)]
impl<C: Id, T: Id, R: Id, Q: Quantity, D: Duration> LeaseStorage<C, T, R, Q, D>
    for MemoryStorage<C, T, R, Q, D>
{
    type Error = Infallible;

    async fn load(
        &self,
        resources: &[R],
        version: u64,
        check_validity: D,
    ) -> Result<Loaded<C, T, R, Q, D>, Infallible> {
        Ok(self.take_over(resources, version, check_validity))
    }

    async fn save(
        &self,
        owned: &[Owned<R>],
        changes: &[LeaseChange<C, T, R, Q, D>],
    ) -> Result<Saved<R>, Infallible> {
        Ok(self.write(owned, changes))
    }
}
