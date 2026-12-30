//! What a run does: its plan, drawn from the seed, and the workload that
//! publishes it and judges the run at its end.
//!
//! There are two shapes: steady, where each client wants the same all the time,
//! and mixed, where the moves of a [`script`] change the demand,
//! the capacities and the weights.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    RandomProvider, SimContext, SimulationError, SimulationResult, TimeProvider, Workload, in_chaos,
};
use sonnette::{
    Algorithm, FairShare, NanosDuration, NoAlgorithm, ProportionalShare, ResourceConfig, Static,
    Weights,
};

use crate::client;
use crate::event::{
    ClientId, Event, HEALED, HEAVIEST_DIFFERS, Key, Mode, RESOURCES, Registry, ResourceId, SPLIT,
    TenantId, What, nanos,
};
use crate::judge::{self, Measures, RETRY, slowest};
use crate::level::{AFTERMATH, Level};
use crate::machine;
use crate::oracle::Rule;
use crate::script::{self, Step};
use crate::system::{Findings, Judge};

/// How many refresh intervals a run lasts once its resources are settled: the
/// three rounds of I7, and one in which the shares stay.
const ROUNDS: u64 = 4;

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
        let admitted: u64 = admitted
            .map(|(key, wants)| {
                let same = demand.iter().filter(|(it, _)| it.resource == key.resource);
                let all: u64 = same.map(|(_, wants)| *wants).sum();
                let capacity = resources[&key.resource].capacity;
                wants * capacity.min(all) / all
            })
            .sum();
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

/// What a run looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Nothing changes, and every resource is shared by `FairShare`.
    Steady,
    /// The moves of a script, and some resources with another algorithm.
    Mixed,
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
            Rule::Static => Box::new(Static),
            Rule::ProportionalShare => Box::new(ProportionalShare),
            Rule::FairShare => Box::new(FairShare),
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
    fn draw(shape: Shape, level: Level, clients: ClientId, random: &impl RandomProvider) -> Self {
        let tenants: TenantId = random.random_range(3..clients.min(5) + 1);
        let weights = (0..tenants)
            .map(|tenant| {
                let weight = NonZeroU64::new(random.random_range(1..4));
                (tenant, weight.expect("at least 1"))
            })
            .collect();
        let resources = (0..random.random_range(1..4))
            .map(|resource| {
                // From the 5 s below which a client does not go.
                let refresh = random.random_range(5..17_u64);
                let planned = PlannedResource {
                    rule: match random.random_range(0..10) {
                        0..3 if shape == Shape::Mixed => Rule::ProportionalShare,
                        3 if shape == Shape::Mixed => Rule::Static,
                        _ => Rule::FairShare,
                    },
                    capacity: random.random_range(50..2_000),
                    lease_length: NanosDuration::from_secs(refresh * random.random_range(3..6)),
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
        // One piece of the work of a tenant costs so much of each resource, and
        // each client has its own rate of pieces. So what a tenant wants of
        // its resources has the same proportions on every client.
        let works_for: Vec<_> = works_for
            .into_iter()
            .map(|(client, tenant)| (client, tenant, random.random_range(1..10_u64)))
            .collect();
        let mut demand = BTreeMap::new();
        for (&resource, planned) in &resources {
            let costs: Vec<u64> = (0..tenants).map(|_| random.random_range(1..10)).collect();
            let cost = |tenant| costs[usize::try_from(tenant).expect("a few tenants")];
            // All that the clients want together, in percent of the capacity.
            let load = random.random_range(25..300_u64);
            let all: u64 = works_for.iter().map(|(_, it, rate)| rate * cost(*it)).sum();
            for &(client, tenant, rate) in &works_for {
                let key = Key {
                    client,
                    tenant,
                    resource,
                };
                let wants = planned.capacity * load * rate * cost(tenant) / (100 * all);
                demand.insert(key, wants.max(1));
            }
        }
        let machines = draw_machines(&resources, &demand, clients, random);
        let mut plan = Self {
            resources,
            machines,
            weights: TenantWeights(weights),
            modes,
            demand,
            script: Vec::new(),
            faults: level.window(),
        };
        if shape == Shape::Mixed {
            plan.script = script::draw(&mut plan, random);
        }
        plan
    }

    /// The heaviest resource of each tenant at the start: the one of whose
    /// capacity it wants the largest part.
    fn heaviest(&self) -> BTreeSet<ResourceId> {
        let mut wants: BTreeMap<TenantId, BTreeMap<ResourceId, u64>> = BTreeMap::new();
        for (key, units) in &self.demand {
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
    fn end(&self) -> Duration {
        let longest = |time: fn(&PlannedResource) -> NanosDuration| {
            self.resources.values().map(|one| time(one).0).max()
        };
        let lease = longest(|one| one.lease_length).unwrap_or(0);
        let refresh = longest(|one| one.refresh_interval).unwrap_or(0);
        let rounds = slowest(ROUNDS * refresh);
        let last = self.script.last().map_or(0, |step| step.at.0);
        // The faults leave an allocator that starts again, and clients that
        // wait after many failures.
        let (started, retry) = if self.faults.is_zero() {
            (0, 0)
        } else {
            (nanos(self.faults + AFTERMATH), RETRY)
        };
        // Learning mode is one lease length, and then come two more.
        let learned = started + slowest(lease);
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
        }
    }
}

#[async_trait]
impl Workload for Driver {
    fn name(&self) -> &'static str {
        "driver"
    }

    async fn setup(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let clients = ctx.topology().ips_in_group(client::GROUP).len();
        let plan = Plan::draw(self.shape, self.level, clients as ClientId, ctx.random());
        let kind = RESOURCES[plan.resources.len() - 1];
        let differs = plan.heaviest().len() > 1;
        let registry = Registry::of(ctx.state());
        registry.start(ctx.time().clone(), plan);
        registry.record(What::Count(kind));
        if differs {
            registry.record(What::Count(HEAVIEST_DIFFERS));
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
        Ok(until(plan.end()).await?)
    }

    async fn check(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let events = registry.events();
        let measures = Measures::of(&events, &plan);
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
        | What::AllocatorBooted
        | What::AllocatorStopped
        | What::ClientBooted { .. }
        | What::ClientStopped { .. }
        | What::FaultsEnded
        | What::Count(SPLIT | HEALED) => {
            let client = match event.what {
                What::ClientBooted { client } | What::ClientStopped { client } => {
                    format!(" {client}")
                }
                _ => String::new(),
            };
            Some(format!(
                "\n    at {} ns: {}{client}",
                event.at,
                event.what.kind()
            ))
        }
        _ => None,
    };
    events.iter().filter_map(line).collect()
}
