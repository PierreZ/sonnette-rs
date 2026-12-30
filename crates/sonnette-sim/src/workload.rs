//! What a run does: its plan, drawn from the seed, and the workload that
//! publishes it and judges the run at its end.
//!
//! There is one shape of demand so far, the steady one: each client wants the
//! same all the time.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    RandomProvider, SimContext, SimulationError, SimulationResult, TimeProvider, Workload,
};
use sonnette::{
    Algorithm, FairShare, NanosDuration, NoAlgorithm, ProportionalShare, ResourceConfig, Static,
    Weights,
};

use crate::client;
use crate::event::{ClientId, Key, Mode, Registry, ResourceId, TenantId};
use crate::judge::{self, Measures, slowest};
use crate::oracle::Rule;
use crate::system::{Findings, Judge};

/// How many refresh intervals a run lasts once its resources are settled: the
/// three rounds of I7, and one in which the shares stay.
const ROUNDS: u64 = 4;

/// For the messages of those refreshes, and for the start.
const SLACK: NanosDuration = NanosDuration::from_secs(30);

/// What the seed drew for a run.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The resources of the allocator.
    pub resources: BTreeMap<ResourceId, PlannedResource>,
    /// The weight of each tenant.
    pub weights: TenantWeights,
    /// The fallback mode of each client.
    pub modes: BTreeMap<ClientId, Mode>,
    /// What each client wants at the start, in units per second.
    pub demand: BTreeMap<Key, u64>,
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
    /// Draws a plan for `clients` clients: one or two resources, and two to
    /// four tenants. Each client works for one tenant or more, and uses every
    /// resource.
    fn draw(clients: ClientId, random: &impl RandomProvider) -> Self {
        let tenants: TenantId = random.random_range(2..5);
        let weights = (0..tenants)
            .map(|tenant| {
                let weight = NonZeroU64::new(random.random_range(1..4));
                (tenant, weight.expect("at least 1"))
            })
            .collect();
        let resources = (0..random.random_range(1..3))
            .map(|resource| {
                // From the 5 s below which a client does not go.
                let refresh = random.random_range(5..17_u64);
                let planned = PlannedResource {
                    rule: Rule::FairShare,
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
            let one = random.random_range(0..tenants);
            let served = (0..tenants).filter(|tenant| *tenant == one || random.random_bool(0.3));
            works_for.extend(served.map(|tenant| (client, tenant)));
        }
        let mut demand = BTreeMap::new();
        for (&resource, planned) in &resources {
            // All that the clients want together, in percent of the capacity.
            let load = random.random_range(25..300_u64);
            let each = planned.capacity * load / 100 / works_for.len() as u64;
            for &(client, tenant) in &works_for {
                let key = Key {
                    client,
                    tenant,
                    resource,
                };
                demand.insert(key, random.random_range(1..2 * each + 2));
            }
        }
        Self {
            resources,
            weights: TenantWeights(weights),
            modes,
            demand,
        }
    }

    /// How long the run lasts: until the resources are settled
    /// (`docs/design/invariants.md`, "Words"), then four refreshes.
    fn length(&self) -> Duration {
        let longest = |time: fn(&PlannedResource) -> NanosDuration| {
            self.resources.values().map(|one| time(one).0).max()
        };
        let lease = longest(|one| one.lease_length).unwrap_or(0);
        let refresh = longest(|one| one.refresh_interval).unwrap_or(0);
        // Learning mode is one lease length, and then come two more.
        let rounds = slowest(ROUNDS * refresh);
        Duration::from_nanos(slowest(3 * lease) + rounds + SLACK.0)
    }
}

/// The driver of a run: it draws the plan, waits, and asks the judges: each
/// one of [`judge::ALL`], and those of the campaign.
pub struct SteadyWorkload {
    judges: &'static [Judge],
    findings: Findings,
}

impl SteadyWorkload {
    /// A workload that asks each of `judges` too at the end, and adds what it
    /// measured to `findings`.
    #[must_use]
    pub fn new(judges: &'static [Judge], findings: &Findings) -> Self {
        let findings = findings.clone();
        Self { judges, findings }
    }
}

#[async_trait]
impl Workload for SteadyWorkload {
    fn name(&self) -> &'static str {
        "steady"
    }

    async fn setup(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let clients = ctx.topology().ips_in_group(client::GROUP).len();
        let plan = Plan::draw(clients as ClientId, ctx.random());
        Registry::of(ctx.state()).start(ctx.time().clone(), plan);
        Ok(())
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (_, plan) = Registry::ready(ctx).await?;
        let slept = ctx.time().sleep(plan.length()).await;
        Ok(slept.map_err(std::io::Error::other)?)
    }

    async fn check(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let events = registry.events();
        self.findings.add(Measures::of(&events, &plan));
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
        Err(SimulationError::InvalidState(red.join("; ")))
    }
}
