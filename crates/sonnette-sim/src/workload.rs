//! What a run does: its plan, drawn from the seed, and the workload that
//! publishes it and judges the run at its end.
//!
//! There are two main shapes: steady, where each client wants the same all the time,
//! and mixed, where the moves of a [`script`] change the demand,
//! the capacities and the weights. The other shapes have several allocators, or
//! are Doorman's.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::ops::RangeInclusive;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    RandomProvider, SimContext, SimulationError, SimulationResult, TimeProvider, Workload, in_chaos,
};
use sonnette::{
    Algorithm, FairShare, NanosDuration, NoAlgorithm, ProportionalShare, ResourceConfig, Static,
    Weights,
};

use crate::event::{
    AllocatorId, BESIDE_GROUP, ClientId, DOMINANT_DIFFERS, Event, GROUP, HEALED, HEAVIEST_DIFFERS,
    Key, Mode, RESOURCES, Registry, ResourceId, SPLIT, SaveOutcome, TenantId, What, nanos,
};
use crate::judge::{self, Measures, RETRY, slowest};
use crate::level::{AFTERMATH, Level};
use crate::machine;
use crate::oracle::Rule;
use crate::planted::{Break, Needs};
use crate::ring::{self, RingPlan};
use crate::script::{self, Step};
use crate::storage::{LONGEST_VALIDITY, StoragePlan};
use crate::system::{CLIENTS, Findings, Judge};
use crate::tree::{self, TreePlan, long_enough};
use crate::{allocator, client};

/// How many refresh intervals a run lasts once its resources are settled: the
/// three rounds of I7, and one in which the shares stay.
const ROUNDS: u64 = 4;

/// The part of the seeds whose allocators save their leases.
const STORED: f64 = 0.5;

/// For the messages of those refreshes, and for the start.
const SLACK: NanosDuration = NanosDuration::from_secs(30);

/// Draws the machines, on seven seeds of ten. Each one can do from a third to
/// one and a half times what the quotas let its client admit at the start, so
/// most are full while every tenant is within its quota.
fn draw_machines(
    resources: &BTreeMap<ResourceId, PlannedResource>,
    demand: &BTreeMap<Key, u64>,
    clients: ClientId,
    random: &impl RandomProvider,
) -> BTreeMap<ClientId, PlannedMachine> {
    let mut machines = BTreeMap::new();
    if random.random_bool(0.3) {
        return machines;
    }
    for client in (0..clients).filter(|_| random.random_bool(0.7)) {
        let admitted = demand.iter().filter(|(key, _)| key.client == client);
        let admitted: u128 = admitted
            .map(|(key, wants)| {
                let same = demand.iter().filter(|(it, _)| it.resource == key.resource);
                let all: u128 = same.map(|(_, wants)| u128::from(*wants)).sum();
                let capacity = u128::from(resources[&key.resource].capacity);
                u128::from(*wants) * capacity.min(all) / all.max(1)
            })
            .sum();
        let admitted = u64::try_from(admitted).expect("at most what it wants");
        let limit = random.random_range(70..96);
        let every = random.random_range(2_000..5_000);
        let planned = PlannedMachine {
            power: admitted.max(1) * machine::COST * random.random_range(30..150) / 100,
            signal: limit - random.random_range(0..30),
            limit,
            margin: random.random_range(0..11),
            measure_every: NanosDuration::from_millis(every),
            latest: NanosDuration::from_millis(random.random_range(0..every / 2)),
            has_bad_reports: random.random_bool(0.6),
        };
        machines.insert(client, planned);
    }
    machines
}

/// The capacities and the wants of a group are in units so small that rounding
/// moves a share by much less than one percent, also when a tenant wants
/// little (`docs/design/dimensions.md`, "In integers").
const GROUP_UNIT: u64 = 10_000_000_000;

/// Draws which of `count` resources are in a group: two of them, three, or
/// none. With three, a group of two is the most frequent, so that a resource
/// alone is often beside it.
fn draw_group(count: ResourceId, random: &impl RandomProvider) -> BTreeSet<ResourceId> {
    let mut group: BTreeSet<_> = (0..count).collect();
    match (count, random.random_range(0..10)) {
        (2, 0..6) | (3, 0..2) => {}
        (3, 2..9) => _ = group.remove(&random.random_range(0..count)),
        _ => group.clear(),
    }
    group
}

/// Draws what each client wants at the start, for each tenant that it works for.
fn draw_demand(
    resources: &BTreeMap<ResourceId, PlannedResource>,
    group: &BTreeSet<ResourceId>,
    tenants: TenantId,
    works_for: &[(ClientId, TenantId)],
    random: &impl RandomProvider,
) -> BTreeMap<Key, u64> {
    // One piece of the work of a tenant costs so much of each resource, and
    // each client has its own rate of pieces. So what a tenant wants of
    // its resources has the same proportions on every client.
    let works_for: Vec<_> = works_for
        .iter()
        .map(|&(client, tenant)| (client, tenant, random.random_range(1..10_u64)))
        .collect();
    // In a group, a tenant may need nothing of one resource. The first one
    // needs them all.
    let unused: BTreeMap<TenantId, ResourceId> = (1..tenants)
        .filter(|_| !group.is_empty() && random.random_bool(0.2))
        .map(|tenant| {
            let place = random.random_range(0..group.len());
            (tenant, *group.iter().nth(place).expect("in the group"))
        })
        .collect();
    // And on half of the groups the clients of a tenant do not all do the
    // same kind of work.
    let is_mixed = !group.is_empty() && random.random_bool(0.5);
    let mut demand = BTreeMap::new();
    for (&resource, planned) in resources {
        let is_grouped = group.contains(&resource);
        let costs: Vec<u64> = (0..tenants).map(|_| random.random_range(1..10)).collect();
        let cost = |tenant| costs[usize::try_from(tenant).expect("a few tenants")];
        let parts: Vec<u64> = works_for
            .iter()
            .map(|(_, tenant, rate)| {
                let mix = if is_grouped && is_mixed {
                    random.random_range(1..5)
                } else {
                    1
                };
                if unused.get(tenant) == Some(&resource) {
                    0
                } else {
                    rate * cost(*tenant) * mix
                }
            })
            .collect();
        // All that the clients want together, in percent of the capacity.
        let load = random.random_range(25..300_u64);
        let all: u64 = parts.iter().sum();
        for (&(client, tenant, _), part) in works_for.iter().zip(parts) {
            let key = Key {
                client,
                tenant,
                resource,
            };
            let wants = u128::from(planned.capacity * load) * u128::from(part);
            let wants = u64::try_from(wants / u128::from(100 * all));
            let wants = wants.expect("a few times the capacity");
            demand.insert(key, if is_grouped { wants } else { wants.max(1) });
        }
    }
    demand
}

/// What a run looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Nothing changes. Each resource is shared by `FairShare`, or is in a group.
    Steady,
    /// The moves of a script, and some resources with another algorithm.
    Mixed,
    /// As [`Mixed`](Self::Mixed), on two to four allocators whose list changes.
    Ring,
    /// As [`Mixed`](Self::Mixed), on a tree of three to seven allocators.
    Tree,
    /// As [`Tree`](Self::Tree), with a ring of two to four roots whose list changes.
    RingTree,
    /// A run of Doorman's own simulation: 45 clients and a tree of 13
    /// allocators, with or without its mishaps
    /// ([`tree`]).
    Doorman {
        /// With one every minute.
        mishaps: bool,
    },
}

impl Shape {
    /// How many allocators a seed may run.
    pub(crate) fn allocators(self) -> RangeInclusive<usize> {
        match self {
            Self::Steady | Self::Mixed => 1..=1,
            Self::Ring => 2..=4,
            Self::Tree => 3..=7,
            Self::RingTree => 4..=8,
            Self::Doorman { .. } => 13..=13,
        }
    }

    /// How many clients a seed may run.
    pub(crate) fn clients(self) -> RangeInclusive<usize> {
        match self {
            Self::Doorman { .. } => 45..=45,
            _ => CLIENTS,
        }
    }
}

/// What the seed drew for a run.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The resources of the allocator.
    pub resources: BTreeMap<ResourceId, PlannedResource>,
    /// The weight of each tenant.
    pub weights: TenantWeights,
    /// The fallback mode of each client.
    pub modes: BTreeMap<ClientId, Mode>,
    /// The machine that does the work of a client. A client without one has only
    /// its quotas.
    pub machines: BTreeMap<ClientId, PlannedMachine>,
    /// What each client wants at the start, in units per second.
    pub demand: BTreeMap<Key, u64>,
    /// What changes later, in order.
    pub script: Vec<Step>,
    /// How long there are faults, from the start of the run.
    pub faults: Duration,
    /// The lists of allocators, or `None` for a run with one allocator and no
    /// ring.
    pub ring: Option<RingPlan>,
    /// The storage of the leases, or `None` for a run whose allocators keep them in
    /// memory only.
    pub storage: Option<StoragePlan>,
    /// The tree of allocators, if there is one. Then allocator 0 is its root, or with a
    /// ring every allocator that is not a node.
    pub tree: Option<TreePlan>,
    /// The bug that is put in on purpose. No seed draws one.
    pub planted: Option<Break>,
}

/// The configuration of a resource.
#[derive(Clone, Copy, Debug)]
pub struct PlannedResource {
    /// How the capacity is shared.
    pub rule: Rule,
    /// The capacity to share, in units per second.
    pub capacity: u64,
    /// How long a lease lasts, and learning mode too.
    pub lease_length: NanosDuration,
    /// How long a client waits before it asks again.
    pub refresh_interval: NanosDuration,
}

/// The machine under a client.
#[derive(Clone, Copy, Debug)]
pub struct PlannedMachine {
    /// What it can do per second, in units of cost.
    pub power: u64,
    /// From this usage on it asks for a rebalance, in percent.
    pub signal: u32,
    /// From this usage on it limits what it admits.
    pub limit: u32,
    /// How far below a threshold its effect ends.
    pub margin: u32,
    /// The time between two measures of the usage.
    pub measure_every: NanosDuration,
    /// A measure reaches sonnette at most so long after it was made.
    pub latest: NanosDuration,
    /// Some measures get lost or repeat an old value, or none comes for a
    /// while.
    pub has_bad_reports: bool,
}

impl PlannedResource {
    pub(crate) fn config(self) -> ResourceConfig {
        let algorithm: Box<dyn Algorithm<u64>> = match self.rule {
            Rule::None => Box::new(NoAlgorithm),
            Rule::ProportionalShare => Box::new(ProportionalShare),
            Rule::FairShare => Box::new(FairShare),
            // A group decides itself, and not with the algorithm of a member
            // (OQ-S33). If that one did, it would give out more than the
            // capacity.
            Rule::Static | Rule::Drf => Box::new(Static),
        };
        ResourceConfig::new(
            self.capacity,
            algorithm,
            self.lease_length,
            self.refresh_interval,
        )
        .expect("a lease lasts longer than a refresh interval")
    }
}

/// The weights of the tenants.
#[derive(Clone, Debug)]
pub struct TenantWeights(pub BTreeMap<TenantId, NonZeroU64>);

impl Weights<TenantId> for TenantWeights {
    fn weight(&self, tenant: &TenantId) -> NonZeroU64 {
        self.0[tenant]
    }
}

impl Plan {
    /// Draws a plan for `clients` clients: one to three resources, and three to
    /// five tenants. Each client works for one tenant or more, each tenant has
    /// a client, and each client uses every resource.
    fn draw(
        shape: Shape,
        level: Level,
        allocators: AllocatorId,
        clients: ClientId,
        needs: Needs,
        random: &impl RandomProvider,
    ) -> Self {
        if let Shape::Doorman { mishaps } = shape {
            return tree::scenario(mishaps, random);
        }
        let roots = match shape {
            Shape::Ring => allocators,
            // Two nodes at least.
            Shape::RingTree => random.random_range(2..(allocators - 2).min(4) + 1),
            _ => 1,
        };
        let has_tree = matches!(shape, Shape::Tree | Shape::RingTree);
        let tree = has_tree.then(|| tree::draw(roots, allocators, clients, random));
        let depth = tree.as_ref().map(TreePlan::depth);
        let tenants: TenantId = random.random_range(3..clients.min(5) + 1);
        let weights = (0..tenants)
            .map(|tenant| {
                let weight = NonZeroU64::new(random.random_range(1..4));
                (tenant, weight.expect("at least 1"))
            })
            .collect();
        let count = [1, 2, 3, 3][random.random_range(0..4)];
        let group = draw_group(count, random);
        let resources = (0..count)
            .map(|resource| {
                // From the 5 s below which a client does not go.
                let refresh = if let Some(depth) = depth {
                    // It halves at each level.
                    random.random_range(5 * u64::from(depth) - 2..21)
                } else {
                    random.random_range(5..17_u64)
                };
                let lease = refresh * random.random_range(3..6);
                let lease = depth.map_or(lease, |depth| long_enough(lease, refresh, depth));
                let is_grouped = group.contains(&resource);
                let unit = if is_grouped { GROUP_UNIT } else { 1 };
                let planned = PlannedResource {
                    rule: match random.random_range(0..10) {
                        _ if is_grouped => Rule::Drf,
                        0..3 if shape != Shape::Steady => Rule::ProportionalShare,
                        3 if shape != Shape::Steady => Rule::Static,
                        _ => Rule::FairShare,
                    },
                    capacity: random.random_range(50..2_000) * unit,
                    lease_length: NanosDuration::from_secs(lease),
                    refresh_interval: NanosDuration::from_secs(refresh),
                };
                (resource, planned)
            })
            .collect::<BTreeMap<_, _>>();
        let modes = (0..clients)
            .map(|client| {
                let modes = [Mode::Pessimistic, Mode::Optimistic, Mode::Safe];
                (client, modes[random.random_range(0..modes.len())])
            })
            .collect();

        let mut works_for = Vec::new();
        for client in 0..clients {
            let one = if client < tenants {
                client
            } else {
                random.random_range(0..tenants)
            };
            let served = (0..tenants).filter(|tenant| *tenant == one || random.random_bool(0.3));
            works_for.extend(served.map(|tenant| (client, tenant)));
        }
        let demand = draw_demand(&resources, &group, tenants, &works_for, random);
        let machines = draw_machines(&resources, &demand, clients, random);
        let mut plan = Self {
            resources,
            machines,
            weights: TenantWeights(weights),
            modes,
            demand,
            script: Vec::new(),
            faults: level.window(),
            ring: None,
            storage: None,
            tree,
            planted: None,
        };
        let is_stored = match needs {
            Needs::Storage | Needs::LongChecks => true,
            Needs::Memory => false,
            Needs::Nothing => random.random_bool(STORED),
        };
        if plan.tree.is_none() && is_stored {
            let leases = plan.resources.values().map(|it| it.lease_length.0);
            let lease = leases.max().unwrap_or(0);
            // It fails with the processes.
            let is_safe = !level.has(Level::Restarts);
            let faults = if is_safe { Duration::ZERO } else { plan.faults };
            let mut storage = StoragePlan::draw(faults, lease, random);
            if needs == Needs::LongChecks {
                storage.check_validity = NanosDuration(LONGEST_VALIDITY);
            }
            plan.storage = Some(storage);
        }
        if shape != Shape::Steady {
            plan.script = script::draw(&mut plan, random);
        }
        if matches!(shape, Shape::Ring | Shape::RingTree) {
            ring::draw(&mut plan, roots, random);
        }
        plan
    }

    /// Whether an allocator is a node of a tree: its capacity is a lease.
    #[must_use]
    pub fn is_node(&self, allocator: AllocatorId) -> bool {
        self.tree.as_ref().is_some_and(|it| it.is_node(allocator))
    }

    /// Those that ask the allocators of the ring, and need its list: all the clients,
    /// or in a tree what is right below the roots.
    pub(crate) fn ring_clients(&self) -> BTreeSet<ClientId> {
        match &self.tree {
            Some(tree) => tree.below_roots().collect(),
            None => self.modes.keys().copied().collect(),
        }
    }

    /// The resources that are shared together, or none.
    #[must_use]
    pub fn group(&self) -> BTreeSet<ResourceId> {
        let resources = self.resources.iter();
        let grouped = resources.filter(|(_, planned)| planned.rule == Rule::Drf);
        grouped.map(|(resource, _)| *resource).collect()
    }

    /// The heaviest resource of each tenant at the start, among `resources`:
    /// the one of whose capacity it wants the largest part.
    fn heaviest(&self, resources: &BTreeSet<ResourceId>) -> BTreeSet<ResourceId> {
        let mut wants: BTreeMap<TenantId, BTreeMap<ResourceId, u64>> = BTreeMap::new();
        let demand = self.demand.iter();
        for (key, units) in demand.filter(|(key, _)| resources.contains(&key.resource)) {
            let tenant = wants.entry(key.tenant).or_default();
            *tenant.entry(key.resource).or_default() += units;
        }
        let capacity = |resource| u128::from(self.resources[resource].capacity);
        let heaviest = wants.values().filter_map(|wants| {
            let heaviest = wants.iter().max_by(|(a, wants_a), (b, wants_b)| {
                let left = u128::from(**wants_a) * capacity(b);
                left.cmp(&(u128::from(**wants_b) * capacity(a)))
            });
            heaviest.map(|(resource, _)| *resource)
        });
        heaviest.collect()
    }

    /// When the run ends. Once the script and the faults are over, nothing
    /// changes until the resources are settled (`docs/design/invariants.md`,
    /// "Words"), and then for four refreshes. A lease that was left silently is
    /// gone by then too.
    fn end(&self, shape: Shape) -> Duration {
        if let Shape::Doorman { .. } = shape {
            return Duration::from_nanos(tree::SCENARIO.0);
        }
        let longest = |time: fn(&PlannedResource) -> NanosDuration| {
            self.resources.values().map(|one| time(one).0).max()
        };
        let lease = longest(|one| one.lease_length).unwrap_or(0);
        let refresh = longest(|one| one.refresh_interval).unwrap_or(0);
        // Three for each level of a tree, and one more.
        let levels = self.tree.as_ref().map_or(1, |tree| u64::from(tree.depth()));
        let rounds = slowest(((ROUNDS - 1) * levels + 1) * refresh);
        let last = self.script.last().map_or(0, |step| step.at.0);
        // A new owner learns too, and a client can wait after its failures when
        // an allocator starts.
        let last_list = ring::last_list(self).map(|it| it.0 + slowest(lease));
        // The faults leave an allocator that starts again, and clients that
        // wait after many failures.
        let started = if self.faults.is_zero() {
            0
        } else {
            nanos(self.faults + AFTERMATH)
        };
        let is_calm = self.faults.is_zero() && self.ring.is_none();
        let retry = if is_calm { 0 } else { RETRY };
        // Learning mode is one lease length, and then come two more.
        let learned = started + slowest(lease);
        let learned = learned.max(last_list.unwrap_or(0));
        let settled = last.max(learned) + slowest(2 * lease);
        Duration::from_nanos(settled + slowest(retry) + rounds + SLACK.0)
    }
}

/// The driver of a run: it draws the plan, plays its script, waits, and asks
/// the judges: each
/// one of [`judge::ALL`], and those of the campaign.
pub struct Driver {
    shape: Shape,
    level: Level,
    judges: &'static [Judge],
    findings: Findings,
    planted: Option<Break>,
    needs: Needs,
}

impl Driver {
    /// A workload of this shape, for processes with the faults of `level`. It
    /// asks each of `judges` too at the end, and adds what it saw to
    /// `findings`.
    #[must_use]
    pub fn new(shape: Shape, level: Level, judges: &'static [Judge], findings: &Findings) -> Self {
        let findings = findings.clone();
        Self {
            shape,
            level,
            judges,
            findings,
            planted: None,
            needs: Needs::Nothing,
        }
    }

    /// The runs are those in which `planted` shows, with the bug or, if not
    /// `is_there`, the same ones without it.
    #[must_use]
    pub fn with_break(mut self, planted: Break, is_there: bool) -> Self {
        self.needs = planted.needs();
        self.planted = is_there.then_some(planted);
        self
    }
}

#[async_trait]
impl Workload for Driver {
    fn name(&self) -> &'static str {
        "driver"
    }

    async fn setup(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let clients = ctx.topology().ips_in_group(client::GROUP).len();
        let allocators = ctx.topology().ips_in_group(allocator::GROUP).len();
        let mut plan = Plan::draw(
            self.shape,
            self.level,
            allocators as AllocatorId,
            clients as ClientId,
            self.needs,
            ctx.random(),
        );
        plan.planted = self.planted;
        let kind = RESOURCES[plan.resources.len() - 1];
        let all = plan.resources.keys().copied().collect();
        let group = plan.group();
        let seen = [
            (HEAVIEST_DIFFERS, plan.heaviest(&all).len() > 1),
            (GROUP, !group.is_empty()),
            (BESIDE_GROUP, !group.is_empty() && group != all),
            (DOMINANT_DIFFERS, plan.heaviest(&group).len() > 1),
        ];
        let registry = Registry::of(ctx.state());
        registry.start(ctx.time().clone(), plan);
        registry.record(What::Count(kind));
        for (name, _) in seen.into_iter().filter(|(_, is_seen)| *is_seen) {
            registry.record(What::Count(name));
        }
        Ok(())
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let start = ctx.time().now();
        let until = async |at: Duration| {
            let left = (start + at).saturating_sub(ctx.time().now());
            let slept = ctx.time().sleep(left).await;
            slept.map_err(std::io::Error::other)
        };
        let mut has_faults = !plan.faults.is_zero();
        for step in &plan.script {
            let at = Duration::from_nanos(step.at.0);
            if has_faults && at >= plan.faults {
                until(plan.faults).await?;
                faults_end(ctx, &registry).await?;
                has_faults = false;
            }
            until(at).await?;
            step.play(&registry);
        }
        if has_faults {
            until(plan.faults).await?;
            faults_end(ctx, &registry).await?;
        }
        Ok(until(plan.end(self.shape)).await?)
    }

    async fn check(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let events = registry.events();
        let mut measures = Measures::of(&events, &plan);
        // Elsewhere the moves decide how much is used, and not sonnette.
        if !matches!(self.shape, Shape::Doorman { .. }) {
            measures.used = None;
        }
        self.findings.add(measures, &events, &plan);
        let red: Vec<_> = judge::ALL
            .iter()
            .chain(self.judges)
            .filter_map(|judge| {
                let error = (judge.check)(&events, &plan).err()?;
                Some(format!("judge {}: {error}", judge.name))
            })
            .collect();
        if red.is_empty() {
            return Ok(());
        }
        let (red, log) = (red.join("; "), log(&events));
        Err(SimulationError::InvalidState(format!("{red}{log}")))
    }
}

/// Waits until moonpool has stopped every fault, and tells the judges.
async fn faults_end(ctx: &SimContext, registry: &Registry) -> SimulationResult<()> {
    while in_chaos() {
        let slept = ctx.time().sleep(Duration::from_millis(1)).await;
        slept.map_err(std::io::Error::other)?;
    }
    registry.record(What::FaultsEnded);
    Ok(())
}

/// The moves of a run and its restarts with their times, to explain a red seed.
fn log(events: &[Event]) -> String {
    let line = |event: &Event| match event.what {
        What::Moved(_)
        | What::AllocatorBooted { .. }
        | What::AllocatorStopped { .. }
        | What::ListPublished { .. }
        | What::ListSeen { .. }
        | What::ResourceGained { .. }
        | What::ResourceGivenUp { .. }
        | What::ResourceLoaded { .. }
        | What::ResourceLost { .. }
        | What::LoadFailed { .. }
        | What::LoadRefused { .. }
        | What::SaveEnded {
            outcome: SaveOutcome::Failed { .. },
            ..
        }
        | What::ClientBooted { .. }
        | What::ClientStopped { .. }
        | What::FaultsEnded
        | What::Count(SPLIT | HEALED) => {
            let who = match event.what {
                What::ClientBooted { client } | What::ClientStopped { client } => {
                    format!(" {client}")
                }
                What::AllocatorBooted { allocator } | What::AllocatorStopped { allocator } => {
                    format!(" {allocator}")
                }
                What::LoadFailed { allocator }
                | What::LoadRefused { allocator, .. }
                | What::SaveEnded { allocator, .. } => format!(" by {allocator}"),
                What::ListPublished { version } => format!(" {version}"),
                What::ListSeen { member, version } => format!(" {version} by {member:?}"),
                What::ResourceGained {
                    allocator,
                    resource,
                }
                | What::ResourceGivenUp {
                    allocator,
                    resource,
                }
                | What::ResourceLoaded {
                    allocator,
                    resource,
                    ..
                }
                | What::ResourceLost {
                    allocator,
                    resource,
                } => format!(" {resource} by {allocator}"),
                _ => String::new(),
            };
            Some(format!(
                "\n    at {} ns: {}{who}",
                event.at,
                event.what.kind()
            ))
        }
        _ => None,
    };
    events.iter().filter_map(line).collect()
}
