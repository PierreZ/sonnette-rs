//! The event stream of a run: what the allocator and each client did.
//!
//! The stream lives in the state of the iteration, outside the simulated
//! processes, so it survives every crash. The time of an event is the time of
//! the world: each process has a clock of its own, and a judge cannot compare
//! two of them.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use moonpool_sim::{SimContext, SimTimeProvider, SimulationResult, StateHandle, TimeProvider};
use sonnette::{FallbackPolicy, NanosDuration, Optimistic, Pessimistic, Refusal, SafeCapacity};

use crate::script::Move;
use crate::storage::Records;
use crate::workload::{Plan, TenantWeights};

/// The rank of a client in its group. It keeps it when it restarts. A node of a
/// tree is a client of its parent, under
/// [an identifier of its own](crate::tree::as_client).
pub type ClientId = u64;
/// The rank of an allocator in its group. It keeps it when it restarts.
pub type AllocatorId = u64;
/// The number of a tenant.
pub type TenantId = u64;
/// The number of a resource.
pub type ResourceId = u64;

/// What a lease is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    /// Who holds the lease.
    pub client: ClientId,
    /// For whom.
    pub tenant: TenantId,
    /// Of what.
    pub resource: ResourceId,
}

/// Who gets a list of allocators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Member {
    /// An allocator, also one that is not in the list.
    Allocator(AllocatorId),
    /// A client.
    Client(ClientId),
}

/// The fallback mode of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Admits nothing.
    Pessimistic,
    /// Admits what the client wants.
    Optimistic,
    /// Admits the safe capacity.
    Safe,
}

impl FallbackPolicy<u64> for Mode {
    fn limit(&self, expired: &sonnette::Expired<u64>) -> sonnette::Limit<u64> {
        match self {
            Self::Pessimistic => Pessimistic.limit(expired),
            Self::Optimistic => Optimistic.limit(expired),
            Self::Safe => SafeCapacity.limit(expired),
        }
    }
}

/// What a client says about a piece of work that needs its quotas and its
/// machine. In the order of the checks (`docs/design/machine-limit.md`, "The
/// answer to an acquire").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    /// The client does not use one of the resources for the tenant.
    NotInUse,
    /// A quota never admits so much at once.
    TooLarge,
    /// A quota has not enough now.
    OverQuota,
    /// The quotas have room, and the machine has not.
    MachineBusy,
    /// Both have room.
    Admitted,
}

impl From<Result<(), Refusal>> for Answer {
    fn from(result: Result<(), Refusal>) -> Self {
        match result {
            Ok(()) => Self::Admitted,
            Err(Refusal::NotInUse) => Self::NotInUse,
            Err(Refusal::TooLarge) => Self::TooLarge,
            Err(Refusal::TenantOverQuota) => Self::OverQuota,
            Err(Refusal::MachineBusy) => Self::MachineBusy,
        }
    }
}

/// What came of a save of stored leases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Everything that the allocator had decided is saved.
    Saved,
    /// Another allocator has taken over some of the resources.
    NotOwner,
    /// An error. The allocator does not know if the changes were written.
    Failed {
        /// They were.
        is_written: bool,
    },
}

/// One thing that happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// When, in nanoseconds of the world.
    pub at: u64,
    /// What.
    pub what: What,
}

/// What happened. A capacity is in units per second, and a length of time in
/// nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// An allocator started, with no lease.
    AllocatorBooted {
        /// Which one.
        allocator: AllocatorId,
    },
    /// The process of the allocator is gone: it crashed, it stopped, or the run
    /// is over.
    AllocatorStopped {
        /// Which one.
        allocator: AllocatorId,
    },
    /// The program made a new list of allocators, the newest one from now on.
    /// The processes get it later (`docs/design/ring.md`, "The list").
    ListPublished {
        /// Its version, which is its place in the plan, from 1.
        version: u64,
    },
    /// A process uses a list from now on.
    ListSeen {
        /// Which process.
        member: Member,
        /// The version of the list.
        version: u64,
    },
    /// An allocator took over a resource, with empty books. Its configuration
    /// comes next.
    ResourceGained {
        /// The allocator.
        allocator: AllocatorId,
        /// The resource.
        resource: ResourceId,
    },
    /// An allocator forgot a resource, with its leases.
    ResourceGivenUp {
        /// The allocator.
        allocator: AllocatorId,
        /// The resource.
        resource: ResourceId,
    },
    /// The allocator got the configuration of a resource.
    ResourceConfigured {
        /// Which allocator.
        allocator: AllocatorId,
        /// The resource.
        resource: ResourceId,
        /// The capacity to share. Zero for a node of a tree: its capacity is
        /// what it holds from its parent.
        capacity: u64,
        /// How long a lease lasts, on the clock of the allocator.
        lease_length: u64,
        /// How long a client waits before it asks again.
        refresh_interval: u64,
        /// How long learning mode lasts, on the clock of the allocator.
        learning_mode_duration: u64,
    },
    /// An allocator loaded a lease from the storage. All those of a resource
    /// come before its [`ResourceLoaded`](Self::ResourceLoaded).
    LeaseLoaded {
        /// Which allocator.
        allocator: AllocatorId,
        /// Whose, and of what.
        key: Key,
        /// How much.
        capacity: u64,
    },
    /// An allocator took over a resource with the saved leases that it has just
    /// loaded, and counts them from now. Its configuration comes next. Before
    /// that it grants nothing.
    ResourceLoaded {
        /// The allocator.
        allocator: AllocatorId,
        /// The resource.
        resource: ResourceId,
        /// The term that the storage gave it. The highest one is the owner: a load
        /// can take over first and be over last.
        term: u64,
        /// The version of its list when the load started. Zero without a ring.
        version: u64,
        /// These are all the leases that can be out, so it has no learning mode.
        complete: bool,
    },
    /// A load failed: the resources do not start yet.
    LoadFailed {
        /// Which allocator.
        allocator: AllocatorId,
    },
    /// The storage refused a load, because another allocator has loaded with a
    /// newer list.
    LoadRefused {
        /// Which allocator.
        allocator: AllocatorId,
        /// The version of its list.
        version: u64,
    },
    /// An allocator began to save what it has decided.
    SaveStarted {
        /// Which allocator.
        allocator: AllocatorId,
    },
    /// The save is over. A restart in the middle of one leaves this out.
    SaveEnded {
        /// Which allocator.
        allocator: AllocatorId,
        /// What came of it.
        outcome: SaveOutcome,
    },
    /// With stored leases, a response left the allocator. Before that no client
    /// can hold its grants. Without a storage a response leaves as soon as it is
    /// decided, and no event says it.
    ResponseSent {
        /// Which allocator.
        allocator: AllocatorId,
        /// To whom.
        client: ClientId,
        /// The number of the request.
        seq: u64,
    },
    /// With stored leases, a response never leaves, because its leases could not
    /// be saved.
    ResponseWithheld {
        /// Which allocator.
        allocator: AllocatorId,
        /// From whom.
        client: ClientId,
        /// The number of the request.
        seq: u64,
    },
    /// An allocator found out at a save that another one has this resource. It
    /// forgets it, and its [`ResourceGivenUp`](Self::ResourceGivenUp) comes next.
    ResourceLost {
        /// The allocator.
        allocator: AllocatorId,
        /// The resource.
        resource: ResourceId,
    },
    /// The allocator decided to grant a lease. With stored leases the client can
    /// only get it with [`ResponseSent`](Self::ResponseSent).
    Granted {
        /// Which allocator.
        allocator: AllocatorId,
        /// To whom, and of what.
        key: Key,
        /// The number of the request.
        seq: u64,
        /// What the request asked for.
        wants: u64,
        /// What the client said that it holds.
        has: Option<u64>,
        /// What it got.
        capacity: u64,
        /// How long the lease lasts, on the clock of the allocator. In a tree, a
        /// node has not always the configured one to give.
        lease_length: u64,
        /// How long the client waits before it asks again.
        refresh_interval: u64,
        /// The safe capacity that the response names.
        safe_capacity: Option<u64>,
        /// Whether the resource was in learning mode.
        learning: bool,
        /// The sum of the leases of the resource right after this grant.
        books: u128,
    },
    /// A node of a tree got a request for something of which it has no lease
    /// itself, and gave no grant (`docs/design/tree.md`, "A node without a
    /// lease").
    Waited {
        /// Which node.
        allocator: AllocatorId,
        /// Who asked, and for what.
        key: Key,
        /// What the request asked for.
        wants: u64,
        /// What the books have for the client: an older lease, or its claim in
        /// learning mode.
        booked: u64,
    },
    /// The allocator freed a lease.
    Freed {
        /// Which allocator.
        allocator: AllocatorId,
        /// Whose, and of what.
        key: Key,
        /// Because the client gave it back. If not, it expired.
        released: bool,
        /// The sum of the leases of the resource once all those that expired
        /// at the same time are gone too.
        books: u128,
    },
    /// A client started, with no lease.
    ClientBooted {
        /// Which one.
        client: ClientId,
    },
    /// The process of a client is gone, with all its leases: it crashed, it
    /// stopped, or the run is over.
    ClientStopped {
        /// Which one.
        client: ClientId,
    },
    /// A client sent a request.
    RequestSent {
        /// Which one.
        client: ClientId,
        /// The number of the request.
        seq: u64,
        /// To which allocator.
        allocator: AllocatorId,
    },
    /// A response arrived at a client, which may ignore it.
    ResponseArrived {
        /// Which one.
        client: ClientId,
        /// The number of the request that the response answers.
        seq: u64,
    },
    /// A client took a grant of a response into use.
    ResponseApplied {
        /// Whose, and of what.
        key: Key,
        /// The number of the request that the response answers.
        seq: u64,
        /// What the client holds now.
        capacity: u64,
        /// The time left until the lease expires, on the clock of the client.
        expires_in: u64,
    },
    /// A client got a grant that had expired already, so it has no lease now. What
    /// else the grant says counts.
    ResponseExpired {
        /// Whose, and of what.
        key: Key,
        /// The request that it answers.
        seq: u64,
    },
    /// The lease of a client expired on its own clock.
    LeaseDropped {
        /// Whose, and of what.
        key: Key,
    },
    /// A client that has no lease works under its fallback mode: after an
    /// expiry, or before its first lease.
    FallbackEntered {
        /// Whose, and of what.
        key: Key,
        /// The mode.
        mode: Mode,
        /// What it may admit, or `None` without a limit.
        limit: Option<u64>,
    },
    /// A client stopped using a resource for a tenant, and sent a release.
    ReleaseSent {
        /// Whose, and of what.
        key: Key,
    },
    /// A client stopped using a resource for a tenant, and told nobody. It
    /// holds nothing any more, but the allocator counts the lease until it
    /// expires.
    LeftSilently {
        /// Whose, and of what.
        key: Key,
    },
    /// A client said in its request that it holds something else than it does.
    ClaimForged {
        /// Whose, and of what.
        key: Key,
        /// What it said.
        has: Option<u64>,
    },
    /// A client admitted work.
    Admitted {
        /// For whom, and of what.
        key: Key,
        /// How much, over all the calls at this instant.
        amount: u64,
        /// Whether it held a lease. If not, the fallback allowed it.
        leased: bool,
    },
    /// A client refused work.
    Refused {
        /// For whom, and of what.
        key: Key,
        /// How much, over all the calls at this instant.
        amount: u64,
        /// Whether it held a lease.
        leased: bool,
    },
    /// The clock of a client that has a machine, or of a node of a tree. The next
    /// events of this client happen at that time of its clock.
    Clock {
        /// Which one.
        client: ClientId,
        /// In nanoseconds of its clock.
        now: u64,
    },
    /// The next piece of work of a client that has a machine needs this. The
    /// answer comes after all that it needs.
    Needed {
        /// For whom, and of what.
        key: Key,
        /// How much.
        amount: u64,
    },
    /// The answer to a piece of work, from the quotas and the machine together.
    Answered {
        /// Which client.
        client: ClientId,
        /// For whom.
        tenant: TenantId,
        /// What the work costs the machine.
        cost: u64,
        /// The answer.
        answer: Answer,
    },
    /// The usage of a machine since the last measure, as it is. What sonnette
    /// hears can be another one, or nothing.
    Measured {
        /// The client of the machine.
        client: ClientId,
        /// In whole percent, rounded down.
        usage: u32,
    },
    /// A usage reached sonnette, and what its report says right after.
    UsageGiven {
        /// The client of the machine.
        client: ClientId,
        /// In whole percent.
        usage: u32,
        /// The machine limits what it admits.
        limiting: bool,
        /// Some work should move to another machine.
        rebalance: bool,
    },
    /// One line of that report: what a tenant asked of the machine in the last
    /// period. The lines come in the order of the report.
    LoadReported {
        /// The client of the machine.
        client: ClientId,
        /// Who asked.
        tenant: TenantId,
        /// What the machine admitted, in units of cost.
        admitted: u128,
        /// What the machine refused.
        refused: u128,
    },
    /// The workload changed what a client wants, or `None` for nothing any
    /// more. The client learns it a little later.
    DemandChanged {
        /// Whose demand, and of what.
        key: Key,
        /// The new demand.
        wants: Option<u64>,
    },
    /// The program of a client saw the demand, and told the client.
    DemandSeen {
        /// Whose demand, and of what.
        key: Key,
        /// What the client is told that it wants.
        wants: u64,
    },
    /// The workload changed the weight of a tenant. The allocator uses it from
    /// its next decision on.
    WeightChanged {
        /// Whose weight.
        tenant: TenantId,
        /// The new weight, above zero.
        weight: u64,
    },
    /// No new fault comes from now on. A process that is down still has to come
    /// back, and a datagram that is late to arrive.
    FaultsEnded,
    /// The workload made a move, or its last part. The events of what it
    /// changed come next.
    Moved(Move),
    /// Something that no other event shows.
    Count(&'static str),
}

/// The move of a client that got a response that it did not wait for.
pub const IGNORED: &str = "response ignored";
/// A client admitted work that needs several resources at once.
pub const TOGETHER: &str = "work on several resources";
/// The number of resources of a run.
pub const RESOURCES: [&str; 3] = ["one resource", "two resources", "three resources"];
/// Two tenants want most, for their capacity, of different resources.
pub const HEAVIEST_DIFFERS: &str = "heaviest resource differs";
/// Some resources are shared together, by `Drf`.
pub const GROUP: &str = "resource group";
/// And another one is shared alone.
pub const BESIDE_GROUP: &str = "resource beside a group";
/// Two tenants have a different dominant resource in the group.
pub const DOMINANT_DIFFERS: &str = "dominant resource differs";
/// A client lied about what it holds.
pub const FORGED: &str = "claim forged";
/// A client asked before the refresh interval was over, because its demand had
/// changed a lot.
pub const EARLY: &str = "early refresh";
/// The allocator was cut off from some clients.
pub const SPLIT: &str = "network split";
/// And then not any more.
pub const HEALED: &str = "split healed";
/// The split lasted longer than any lease.
pub const LONG_SPLIT: &str = "split longer than a lease";
/// An allocator of a tree was cut off from another one.
pub const NODE_CUT: &str = "split between two allocators";
/// A usage was measured and never reached sonnette.
pub const USAGE_LOST: &str = "usage lost";
/// Sonnette got an old usage again instead of the new one.
pub const USAGE_FROZEN: &str = "usage frozen";
/// The reports of usage stopped for a while.
pub const REPORTS_STOP: &str = "reports of usage stop";

impl What {
    /// The name of the kind of this event.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AllocatorBooted { .. } => "allocator booted",
            Self::AllocatorStopped { .. } => "allocator stopped",
            Self::ListPublished { .. } => "list published",
            Self::ListSeen { .. } => "list seen",
            Self::ResourceGained { .. } => "resource gained",
            Self::ResourceGivenUp { .. } => "resource given up",
            Self::ResourceConfigured { .. } => "resource configured",
            Self::LeaseLoaded { .. } => "lease loaded",
            Self::ResourceLoaded { complete: true, .. } => "resource loaded, complete",
            Self::ResourceLoaded { .. } => "resource loaded, not complete",
            Self::LoadFailed { .. } => "load failed",
            Self::LoadRefused { .. } => "load with an old list refused",
            Self::SaveStarted { .. } => "save started",
            Self::SaveEnded { outcome, .. } => match outcome {
                SaveOutcome::Saved => "saved",
                SaveOutcome::NotOwner => "save of another owner refused",
                SaveOutcome::Failed { .. } => "save with an unknown outcome",
            },
            Self::ResponseSent { .. } => "response sent",
            Self::ResponseWithheld { .. } => "response withheld",
            Self::ResourceLost { .. } => "resource lost to another allocator",
            Self::Granted { learning: true, .. } => "granted in learning mode",
            Self::Granted { .. } => "granted",
            Self::Waited { .. } => "no grant without a lease",
            Self::Freed { released: true, .. } => "lease released",
            Self::Freed { .. } => "lease cleaned",
            Self::ClientBooted { .. } => "client booted",
            Self::ClientStopped { .. } => "client stopped",
            Self::RequestSent { .. } => "request sent",
            Self::ResponseArrived { .. } => "response arrived",
            Self::ResponseApplied { .. } => "response applied",
            Self::ResponseExpired { .. } => "response expired on its way",
            Self::LeaseDropped { .. } => "lease dropped",
            Self::FallbackEntered { .. } => "fallback entered",
            Self::ReleaseSent { .. } => "release sent",
            Self::LeftSilently { .. } => "left silently",
            Self::ClaimForged { .. } => FORGED,
            Self::Admitted { leased: true, .. } => "admitted on a lease",
            Self::Admitted { .. } => "admitted on a fallback",
            Self::Refused { .. } => "refused",
            Self::Clock { .. } => "clock read",
            Self::Needed { .. } => "work needs a resource",
            Self::Answered { answer, .. } => match answer {
                Answer::NotInUse => "refused: not in use",
                Answer::TooLarge => "refused: too large",
                Answer::OverQuota => "refused: over quota",
                Answer::MachineBusy => "refused: machine busy",
                Answer::Admitted => "admitted by the quota and the machine",
            },
            Self::Measured { .. } => "usage measured",
            Self::UsageGiven { .. } => "usage given",
            Self::LoadReported { .. } => "load reported",
            Self::DemandChanged { .. } => "demand changed",
            Self::DemandSeen { .. } => "demand seen",
            Self::WeightChanged { .. } => "weight changed",
            Self::FaultsEnded => "faults ended",
            Self::Moved(made) => made.name(),
            Self::Count(name) => name,
        }
    }
}

/// The key of the [`Registry`] in the state of the iteration.
const REGISTRY: &str = "sonnette";

/// How long a process waits before it looks again for the plan.
const WAIT: Duration = Duration::from_millis(1);

/// How the last stay of a client with a key ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Departure {
    /// How many times the client had to stop using the key.
    pub count: u64,
    /// Whether the last one is without a release.
    pub silently: bool,
}

/// What a client says that it holds, when that is not the truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// This much, of everything.
    False(u64),
    /// What it said in its previous request.
    Stale,
}

/// What the operator of the allocator can change during a run.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Grows with each change.
    pub version: u64,
    /// The capacity of each resource.
    pub capacities: BTreeMap<ResourceId, u64>,
    /// The weights of the tenants.
    pub weights: TenantWeights,
}

/// What the processes and the workload of one iteration share: the plan, the
/// demand, the settings of the allocator and the event stream. A clone is the same registry.
#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<Shared>>);

#[derive(Default)]
struct Shared {
    /// The clock of the workload, which is that of the world.
    world: Option<SimTimeProvider>,
    plan: Option<Arc<Plan>>,
    demand: BTreeMap<Key, u64>,
    departures: BTreeMap<Key, Departure>,
    /// The next claim of a client, if it has to lie.
    claims: BTreeMap<ClientId, Claim>,
    settings: Option<Settings>,
    /// When the run started.
    started: u64,
    /// When each list was published, the first one first.
    published: Vec<u64>,
    /// The first `seq` that each client has not used yet.
    next_seq: BTreeMap<ClientId, u64>,
    /// The storage of the leases, for the seeds that have one.
    records: Records,
    /// The faults are over.
    is_quiet: bool,
    events: Vec<Event>,
}

impl Registry {
    /// The registry of this iteration, created on the first call.
    #[must_use]
    pub fn of(state: &StateHandle) -> Self {
        if let Some(registry) = state.get::<Self>(REGISTRY) {
            return registry;
        }
        let registry = Self::default();
        state.publish(REGISTRY, registry.clone());
        registry
    }

    /// Starts the run: takes the clock of a workload as the time of the world,
    /// and publishes the plan, its demand and its settings.
    pub fn start(&self, world: SimTimeProvider, plan: Plan) {
        let demand = plan.demand.clone();
        let capacities = plan.resources.iter();
        let settings = Settings {
            version: 0,
            capacities: capacities.map(|(it, one)| (*it, one.capacity)).collect(),
            weights: plan.weights.clone(),
        };
        let mut shared = self.lock();
        shared.settings = Some(settings);
        shared.started = nanos(world.now());
        shared.world = Some(world);
        let has_ring = plan.ring.is_some();
        shared.plan = Some(Arc::new(plan));
        drop(shared);
        if has_ring {
            self.publish_list();
        }
        for (key, wants) in demand {
            self.set_demand(key, wants);
        }
    }

    /// The registry with its plan, for a process. The processes boot before
    /// the workload starts the run.
    ///
    /// # Errors
    ///
    /// When the simulation ends first.
    pub async fn ready(ctx: &SimContext) -> SimulationResult<(Self, Arc<Plan>)> {
        Self::wait(ctx.state(), ctx.time()).await
    }

    /// As [`ready`](Self::ready), for what has no [`SimContext`].
    pub(crate) async fn wait(
        state: &StateHandle,
        time: &SimTimeProvider,
    ) -> SimulationResult<(Self, Arc<Plan>)> {
        let registry = Self::of(state);
        loop {
            let plan = registry.lock().plan.clone();
            if let Some(plan) = plan {
                return Ok((registry, plan));
            }
            time.sleep(WAIT).await.map_err(std::io::Error::other)?;
        }
    }

    /// Changes what a client wants.
    pub fn set_demand(&self, key: Key, wants: u64) {
        self.lock().demand.insert(key, wants);
        let wants = Some(wants);
        self.record(What::DemandChanged { key, wants });
    }

    /// The client stops using the resource for this tenant. It sends a
    /// release, or leaves `silently`. With a new demand at the same instant,
    /// it stops and starts again.
    pub fn leave(&self, key: Key, silently: bool) {
        let mut shared = self.lock();
        shared.demand.remove(&key);
        let departure = shared.departures.entry(key).or_default();
        departure.count += 1;
        departure.silently = silently;
        drop(shared);
        self.record(What::DemandChanged { key, wants: None });
    }

    /// How `key` was left the last time.
    #[must_use]
    pub fn departure(&self, key: Key) -> Departure {
        self.lock()
            .departures
            .get(&key)
            .copied()
            .unwrap_or_default()
    }

    /// Makes `client` lie in its next request.
    pub fn forge(&self, client: ClientId, claim: Claim) {
        self.lock().claims.insert(client, claim);
    }

    /// The lie that `client` has to tell now, once.
    #[must_use]
    pub fn take_claim(&self, client: ClientId) -> Option<Claim> {
        self.lock().claims.remove(&client)
    }

    /// Changes the capacity of a resource. The allocator records it when it
    /// configures the resource.
    pub fn set_capacity(&self, resource: ResourceId, capacity: u64) {
        self.change_settings(|settings| {
            settings.capacities.insert(resource, capacity);
        });
    }

    /// Changes the weight of a tenant.
    pub fn set_weight(&self, tenant: TenantId, weight: NonZeroU64) {
        self.change_settings(|settings| {
            settings.weights.0.insert(tenant, weight);
        });
        let weight = weight.get();
        self.record(What::WeightChanged { tenant, weight });
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut shared = self.lock();
        let settings = shared
            .settings
            .as_mut()
            .expect("the workload started first");
        settings.version += 1;
        change(settings);
    }

    /// The settings of the allocator, unless `seen` is their version.
    #[must_use]
    pub fn settings(&self, seen: Option<u64>) -> Option<Settings> {
        let shared = self.lock();
        let settings = shared.settings.as_ref();
        settings.filter(|it| Some(it.version) != seen).cloned()
    }

    /// The next list of the plan is the newest one from now on.
    pub fn publish_list(&self) {
        let mut shared = self.lock();
        let now = shared.now();
        shared.published.push(now);
        let version = shared.published.len() as u64;
        drop(shared);
        self.record(What::ListPublished { version });
    }

    /// The version of the list that `member` gets now, or `None` if it has the
    /// latest one that reached it. A process that starts, with `seen` at
    /// `None`, asks the program for the newest one
    /// (`docs/design/ring.md`, "The list").
    #[must_use]
    pub fn list(&self, member: Member, seen: Option<u64>) -> Option<u64> {
        let shared = self.lock();
        let newest = shared.published.len() as u64;
        let Some(seen) = seen else {
            return (newest > 0).then_some(newest);
        };
        let mut newer = (seen + 1..=newest).rev();
        newer.find(|version| shared.has_reached(member, *version))
    }

    /// Whether the plan has `allocator` out of order now.
    #[must_use]
    pub fn is_off(&self, allocator: AllocatorId) -> bool {
        let shared = self.lock();
        let tree = shared.plan.as_ref().and_then(|plan| plan.tree.as_ref());
        let mut outages = tree.into_iter().flat_map(|tree| &tree.outages);
        let since = shared.now() - shared.started;
        if outages.any(|it| it.allocator == allocator && (it.from.0..it.until.0).contains(&since)) {
            return true;
        }
        let ring = shared.plan.as_ref().and_then(|plan| plan.ring.as_ref());
        let mut off = ring.into_iter().flat_map(|ring| &ring.off);
        off.any(|off| {
            let is_back = |version| shared.has_reached(Member::Allocator(allocator), version);
            off.allocator == allocator
                && shared.now() >= shared.started + off.from.0
                && !off.until.is_some_and(is_back)
        })
    }

    /// What `client` wants now.
    #[must_use]
    pub fn demand(&self, client: ClientId) -> BTreeMap<Key, u64> {
        let shared = self.lock();
        let own = shared.demand.iter().filter(|(key, _)| key.client == client);
        own.map(|(key, wants)| (*key, *wants)).collect()
    }

    /// The first `seq` of a client that starts: above every one that it used
    /// before (`docs/design/open-questions.md`, OQ-S26).
    #[must_use]
    pub fn first_seq(&self, client: ClientId) -> u64 {
        self.lock().next_seq.get(&client).copied().unwrap_or(0)
    }

    /// What the storage holds.
    pub(crate) fn records(&self) -> Records {
        self.lock().records.clone()
    }

    /// Whether there can be faults now.
    pub(crate) fn has_faults(&self) -> bool {
        let shared = self.lock();
        let has_some = shared.plan.as_ref().is_some_and(|it| !it.faults.is_zero());
        has_some && !shared.is_quiet
    }

    /// The time since the start of the run.
    pub(crate) fn ran(&self) -> NanosDuration {
        let shared = self.lock();
        NanosDuration(shared.now() - shared.started)
    }

    /// Adds an event that happens now.
    ///
    /// # Panics
    ///
    /// Before [`start`](Self::start): nothing happens then.
    pub fn record(&self, what: What) {
        let mut shared = self.lock();
        let at = shared.now();
        if let What::RequestSent { client, seq, .. } = what {
            let next = shared.next_seq.entry(client).or_default();
            *next = (*next).max(seq + 1);
        }
        shared.is_quiet |= what == What::FaultsEnded;
        shared.events.push(Event { at, what });
    }

    /// The stream so far.
    #[must_use]
    pub fn events(&self) -> Vec<Event> {
        self.lock().events.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shared {
    fn now(&self) -> u64 {
        let world = self.world.as_ref().expect("the workload started first");
        nanos(world.now())
    }

    fn has_reached(&self, member: Member, version: u64) -> bool {
        let place = usize::try_from(version - 1).expect("a few lists");
        let ring = self.plan.as_ref().and_then(|plan| plan.ring.as_ref());
        let delay = ring.and_then(|ring| ring.lists[place].reach.get(&member));
        let published = self.published.get(place);
        delay
            .zip(published)
            .is_some_and(|(delay, at)| at + delay.0 <= self.now())
    }
}

/// Records an event when the process that has it is gone. A crash drops all that
/// a process has, at its instant.
pub(crate) struct LastWord(pub(crate) Registry, pub(crate) What);

impl Drop for LastWord {
    fn drop(&mut self) {
        self.0.record(self.1);
    }
}

/// The reading of a simulated clock in nanoseconds.
pub(crate) fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).expect("a run lasts less than 584 years")
}
