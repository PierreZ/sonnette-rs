//! The storage of the leases, on the seeds that have one: a database that
//! outlives every process, and that fails (`docs/design/failover.md`, "Stored
//! leases").
//!
//! What it holds is in the state of the iteration. It never says "answer
//! anyway" and never starts a resource without a term: both put a capacity out
//! twice by design.

use std::fmt;
use std::ops::Range;
use std::time::Duration;

use moonpool_sim::{RandomProvider, SimRandomProvider, SimTimeProvider, TimeProvider};
use sonnette::{LeaseChange, LeaseStorage, Loaded, MemoryStorage, NanosDuration, Owned, Saved};

use crate::event::{AllocatorId, ClientId, Registry, ResourceId, SaveOutcome, TenantId, What};

/// What the storage holds. A clone is the same one.
pub(crate) type Records = MemoryStorage<ClientId, TenantId, ResourceId>;

const MILLI: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MILLI;

/// How long a call takes, half of it before its transaction.
const QUICK: Range<u64> = MILLI..20 * MILLI;
/// And a slow one: also longer than the request timeout of a client.
const SLOW: Range<u64> = SECOND / 2..10 * SECOND;

/// The storage of a run.
#[derive(Clone, Debug)]
pub struct StoragePlan {
    /// The part of the saves that fail, in percent, while there are faults. Twice
    /// as many loads do, because there are few of them.
    pub failing: u32,
    /// The part of the calls that are slow, in the same time.
    pub slow: u32,
    /// Every call that starts in one of these times fails. From the start of
    /// the run.
    pub outages: Vec<Range<NanosDuration>>,
    /// A bug that is put in on purpose: a load that is complete has lost its
    /// largest lease. No seed draws it.
    pub loses_a_lease: bool,
}

impl StoragePlan {
    /// A storage without a fault.
    #[must_use]
    pub fn sound() -> Self {
        Self {
            failing: 0,
            slow: 0,
            outages: Vec::new(),
            loses_a_lease: false,
        }
    }

    /// A storage without a fault, or one that fails in the first `faults` of the
    /// run, with leases of `lease` nanoseconds.
    pub(crate) fn draw(faults: Duration, lease: u64, random: &impl RandomProvider) -> Self {
        let mut plan = Self::sound();
        if !faults.is_zero() {
            plan.failing = random.random_range(5..35);
            plan.slow = random.random_range(5..35);
            let window = crate::event::nanos(faults);
            for _ in 0..random.random_range(0..3) {
                let from = random.random_range(0..window);
                // Often until the leases expire.
                let until = from + random.random_range(SECOND..lease * 3 / 2);
                plan.outages.push(NanosDuration(from)..NanosDuration(until));
            }
        }
        plan
    }
}

/// The call failed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Failed;

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the storage did not answer")
    }
}

/// The storage, as one allocator reaches it.
#[derive(Clone)]
pub(crate) struct Storage {
    pub(crate) allocator: AllocatorId,
    pub(crate) plan: StoragePlan,
    pub(crate) registry: Registry,
    pub(crate) time: SimTimeProvider,
    pub(crate) random: SimRandomProvider,
}

/// What happens to one call.
struct Fate {
    /// The time before the transaction, and after it.
    waits: [Duration; 2],
    fails: bool,
    /// It fails after the transaction.
    is_written: bool,
}

impl Storage {
    fn fate(&self, failing: u32) -> Fate {
        let has_faults = self.registry.has_faults();
        let happens = |percent| has_faults && self.random.random_range(0..100) < percent;
        let range = if happens(self.plan.slow) { SLOW } else { QUICK };
        let wait = || Duration::from_nanos(self.random.random_range(range.clone()) / 2);
        let waits = [wait(), wait()];
        let ran = self.registry.ran();
        let is_out = has_faults && self.plan.outages.iter().any(|it| it.contains(&ran));
        Fate {
            waits,
            fails: is_out || happens(failing),
            is_written: !is_out && self.random.random_bool(0.5),
        }
    }

    async fn wait(&self, time: Duration) -> Result<(), Failed> {
        self.time.sleep(time).await.map_err(|_| Failed)
    }

    fn save_ended(&self, outcome: SaveOutcome) {
        let allocator = self.allocator;
        let ended = What::SaveEnded { allocator, outcome };
        self.registry.record(ended);
    }

    /// The bug of [`StoragePlan::loses_a_lease`].
    fn lose(&self, loaded: &mut Loaded<ClientId, TenantId, ResourceId>) {
        if let Loaded::Leases {
            leases,
            complete: true,
            ..
        } = loaded
            && self.plan.loses_a_lease
        {
            let largest = (0..leases.len()).max_by_key(|place| leases[*place].1.has);
            largest.map(|place| leases.remove(place));
        }
    }
}

impl LeaseStorage<ClientId, TenantId, ResourceId> for Storage {
    type Error = Failed;

    async fn load(
        &self,
        resources: &[ResourceId],
        version: u64,
    ) -> Result<Loaded<ClientId, TenantId, ResourceId>, Failed> {
        let fate = self.fate(2 * self.plan.failing);
        self.wait(fate.waits[0]).await?;
        // One that fails after its transaction has taken the resources over all
        // the same.
        let mut loaded = Loaded::NotYet;
        if !fate.fails || fate.is_written {
            let records = self.registry.records();
            let Ok(records) = records.load(resources, version).await;
            loaded = records;
        }
        self.wait(fate.waits[1]).await?;
        let allocator = self.allocator;
        if fate.fails {
            self.registry.record(What::LoadFailed { allocator });
            return Err(Failed);
        }
        if loaded == Loaded::NotYet {
            self.registry
                .record(What::LoadRefused { allocator, version });
        }
        self.lose(&mut loaded);
        Ok(loaded)
    }

    async fn save(
        &self,
        owned: &[Owned<ResourceId>],
        changes: &[LeaseChange<ClientId, TenantId, ResourceId>],
    ) -> Result<Saved<ResourceId>, Failed> {
        let allocator = self.allocator;
        self.registry.record(What::SaveStarted { allocator });
        let fate = self.fate(self.plan.failing);
        self.wait(fate.waits[0]).await?;
        let mut saved = Saved::Done;
        if !fate.fails || fate.is_written {
            let records = self.registry.records();
            let Ok(written) = records.save(owned, changes).await;
            saved = written;
        }
        self.wait(fate.waits[1]).await?;
        if fate.fails {
            // The allocator cannot know which one it is.
            let is_written = fate.is_written && saved == Saved::Done;
            self.save_ended(SaveOutcome::Failed { is_written });
            return Err(Failed);
        }
        self.save_ended(if saved == Saved::Done {
            SaveOutcome::Saved
        } else {
            SaveOutcome::NotOwner
        });
        Ok(saved)
    }
}
