//! What changes during a run: a mix of moves, drawn from the seed before the
//! run starts.
//!
//! Each seed takes about half of the moves, in an order of its own, and close
//! enough that they overlap. There are three kinds, as in
//! <https://pierrezemb.fr/posts/writing-rust-fdb-workloads-that-find-bugs/>:
//! what happens every day, what a client should not say but can, and what
//! somebody does to make trouble.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::ops::Range;

use moonpool_sim::RandomProvider;
use sonnette::NanosDuration;

use crate::event::{Claim, ClientId, Key, Registry, ResourceId, TenantId, nanos};
use crate::judge::slowest;
use crate::oracle::Rule;
use crate::workload::Plan;

/// A resource that the allocator does not know.
pub const UNKNOWN: ResourceId = 99;

const SECOND: u64 = 1_000_000_000;

/// One thing that the workload does during a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Move {
    /// A tenant multiplies what it wants, for a while.
    Spike,
    /// A tenant starts in the middle of the run.
    Arrival,
    /// A tenant stops, and its clients say so.
    LeaveWithRelease,
    /// A tenant stops, and nobody tells the allocator.
    LeaveWithoutRelease,
    /// A tenant that wanted nothing for three leases wants a lot.
    WakeUp,
    /// The capacity of a resource goes up.
    CapacityUp,
    /// The capacity of a resource goes down.
    CapacityDown,
    /// A client wants the largest number that there is.
    HugeWants,
    /// A resource has no capacity at all.
    NoCapacity,
    /// A client asks for a resource that the allocator does not know.
    UnknownResource,
    /// A client says that it holds what it does not hold.
    FalseClaim,
    /// A client says that it holds what it held before.
    StaleClaim,
    /// A tenant weighs far more than the others.
    ExtremeWeight,
    /// The weights of the tenants change.
    NewWeights,
    /// What everybody wants triples or falls at one instant, so that all the
    /// clients ask at once.
    Herd,
    /// A tenant stops and starts again at one instant, with its messages still
    /// on their way (`docs/design/open-questions.md`, OQ-S27).
    ComeBack,
}

impl Move {
    /// Every move.
    pub const ALL: [Self; 16] = [
        Self::Spike,
        Self::Arrival,
        Self::LeaveWithRelease,
        Self::LeaveWithoutRelease,
        Self::WakeUp,
        Self::CapacityUp,
        Self::CapacityDown,
        Self::HugeWants,
        Self::NoCapacity,
        Self::UnknownResource,
        Self::FalseClaim,
        Self::StaleClaim,
        Self::ExtremeWeight,
        Self::NewWeights,
        Self::Herd,
        Self::ComeBack,
    ];

    /// The name that a report shows.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Spike => "spike",
            Self::Arrival => "arrival",
            Self::LeaveWithRelease => "leave with release",
            Self::LeaveWithoutRelease => "leave without release",
            Self::WakeUp => "wake-up",
            Self::CapacityUp => "capacity up",
            Self::CapacityDown => "capacity down",
            Self::HugeWants => "huge wants",
            Self::NoCapacity => "no capacity",
            Self::UnknownResource => "unknown resource",
            Self::FalseClaim => "false claim",
            Self::StaleClaim => "stale claim",
            Self::ExtremeWeight => "extreme weight",
            Self::NewWeights => "new weights",
            Self::Herd => "herd",
            Self::ComeBack => "leave and come back",
        }
    }
}

/// One change of what a process reads from the [`Registry`].
#[derive(Clone, Copy, Debug)]
pub enum Change {
    /// A client wants this much.
    Wants(Key, u64),
    /// A client stops using something.
    Leave {
        /// What.
        key: Key,
        /// Without a release.
        silently: bool,
    },
    /// The capacity of a resource.
    Capacity(ResourceId, u64),
    /// The weight of a tenant.
    Weight(TenantId, NonZeroU64),
    /// What a client says in its next request.
    Claim(ClientId, Claim),
    /// The next list of allocators is the newest one.
    List,
}

/// Changes that happen at one instant.
#[derive(Clone, Debug)]
pub struct Step {
    /// When, counted from the start of the run.
    pub at: NanosDuration,
    /// The move that is done with this step, or `None` for a part of a move
    /// that comes before or after.
    pub done: Option<Move>,
    /// What changes, in this order.
    pub changes: Vec<Change>,
}

impl Step {
    /// Does it.
    pub(crate) fn play(&self, registry: &Registry) {
        if let Some(done) = self.done {
            registry.record(crate::event::What::Moved(done));
        }
        for change in &self.changes {
            match *change {
                Change::Wants(key, wants) => registry.set_demand(key, wants),
                Change::Leave { key, silently } => registry.leave(key, silently),
                Change::Capacity(resource, capacity) => registry.set_capacity(resource, capacity),
                Change::Weight(tenant, weight) => registry.set_weight(tenant, weight),
                Change::Claim(client, claim) => registry.forge(client, claim),
                Change::List => registry.publish_list(),
            }
        }
    }
}

/// Draws the moves of a run that starts with `plan`. A tenant that arrives
/// later is taken out of the demand of the plan.
pub(crate) fn draw(plan: &mut Plan, random: &impl RandomProvider) -> Vec<Step> {
    let mut moves = Vec::new();
    for one in Move::ALL {
        if random.random_bool(0.5) {
            let place = random.random_range(0..moves.len() + 1);
            moves.insert(place, one);
        }
    }
    let mut arriving = BTreeMap::new();
    if moves.contains(&Move::Arrival) {
        let last = *plan.weights.0.keys().last().expect("there are tenants");
        arriving = plan
            .demand
            .extract_if(.., |key, _| key.tenant == last)
            .collect();
    }
    let resources = plan.resources.values();
    let mut draw = Draw {
        plan,
        random,
        demand: plan.demand.clone(),
        arriving,
        capacities: plan
            .resources
            .iter()
            .map(|(it, one)| (*it, one.capacity))
            .collect(),
        lease: resources
            .clone()
            .map(|it| it.lease_length.0)
            .max()
            .unwrap_or(0),
        refresh: resources.map(|it| it.refresh_interval.0).max().unwrap_or(0),
        now: 0,
        tenants_busy: BTreeMap::new(),
        resources_busy: BTreeMap::new(),
        steps: Vec::new(),
    };
    // In learning mode or after it.
    draw.now = draw.within(0..2 * draw.lease);
    // The last third comes after the faults.
    let after = moves.len() - moves.len() / 3;
    let faults = nanos(plan.faults);
    for (place, one) in moves.into_iter().enumerate() {
        if place == after {
            draw.now = draw.now.max(faults);
        }
        draw.make(one);
        // Often on top of the last one, and sometimes after a quiet moment.
        let gap = if random.random_bool(0.3) {
            SECOND
        } else {
            2 * draw.refresh
        };
        draw.now += draw.within(0..gap);
    }
    // The sort keeps the order of what happens at one instant.
    draw.steps.sort_by_key(|step| step.at);
    draw.steps
}

/// The run so far, as the moves leave it.
struct Draw<'a, R> {
    plan: &'a Plan,
    random: &'a R,
    demand: BTreeMap<Key, u64>,
    /// The demand of the tenant that is not there yet.
    arriving: BTreeMap<Key, u64>,
    capacities: BTreeMap<ResourceId, u64>,
    /// The longest of the resources.
    lease: u64,
    refresh: u64,
    now: u64,
    /// Until when a move of several steps has a tenant or a resource. No other
    /// move touches it, so what the last step restores is still right.
    tenants_busy: BTreeMap<TenantId, u64>,
    resources_busy: BTreeMap<ResourceId, u64>,
    steps: Vec<Step>,
}

impl<R: RandomProvider> Draw<'_, R> {
    fn within(&self, range: Range<u64>) -> u64 {
        self.random.random_range(range)
    }

    /// `None` without a choice.
    fn one_of<T: Copy>(&self, all: &[T]) -> Option<T> {
        (!all.is_empty()).then(|| all[self.random.random_range(0..all.len())])
    }

    fn step(&mut self, at: u64, done: Option<Move>, changes: Vec<Change>) {
        let at = NanosDuration(at);
        self.steps.push(Step { at, done, changes });
    }

    /// The tenants that no move has now.
    fn free_tenants(&self) -> Vec<TenantId> {
        let mut free: Vec<_> = self.demand.keys().map(|key| key.tenant).collect();
        free.sort_unstable();
        free.dedup();
        free.retain(|it| self.tenants_busy.get(it).is_none_or(|end| *end < self.now));
        free
    }

    /// A tenant that no move has. Waits for one if it has to.
    fn free_tenant(&mut self) -> Option<TenantId> {
        if self.free_tenants().is_empty() {
            let ends = self.tenants_busy.values().filter(|end| **end >= self.now);
            self.now = ends.min()? + 1;
        }
        self.one_of(&self.free_tenants())
    }

    /// A resource that no move has. Waits for one if it has to.
    fn free_resource(&mut self) -> Option<ResourceId> {
        let free = |draw: &Self| -> Vec<_> {
            let busy = |it: &_| {
                draw.resources_busy
                    .get(it)
                    .is_some_and(|end| *end >= draw.now)
            };
            draw.capacities
                .keys()
                .copied()
                .filter(|it| !busy(it))
                .collect()
        };
        if free(self).is_empty() {
            let ends = self.resources_busy.values().filter(|end| **end >= self.now);
            self.now = ends.min()? + 1;
        }
        self.one_of(&free(self))
    }

    fn of_tenant(&self, tenant: TenantId) -> Vec<(Key, u64)> {
        let own = self.demand.iter().filter(|(key, _)| key.tenant == tenant);
        own.map(|(key, wants)| (*key, *wants)).collect()
    }

    /// The most that a client may want. The exact fractions of the oracle set
    /// the bound for `ProportionalShare`. In a group, the sum of a tenant has
    /// to fit too: at the largest number, the allocator would change its mix.
    fn largest_wants(&self, resource: ResourceId) -> u64 {
        match self.plan.resources.get(&resource).map(|it| it.rule) {
            Some(Rule::ProportionalShare) => 200_000,
            Some(Rule::Drf) => 1 << 58,
            _ => u64::MAX,
        }
    }

    /// The most that the client of `key` may want of it. In a group, it wants
    /// as many times more of the other resources: next to wants of another size,
    /// rounding has no useful bound (`docs/design/dimensions.md`, "In
    /// integers").
    fn huge(&self, key: Key) -> Vec<(Key, u64)> {
        let most = self.largest_wants(key.resource);
        let group = self.plan.group();
        if !group.contains(&key.resource) {
            return vec![(key, most)];
        }
        let members = group.into_iter().map(|resource| Key { resource, ..key });
        let wants: Vec<_> = members.map(|key| (key, self.demand[&key])).collect();
        let largest = wants.iter().map(|(_, wants)| *wants).max().unwrap_or(0);
        let factor = most / largest.max(1);
        let huge = wants.into_iter().map(|(key, wants)| (key, wants * factor));
        huge.collect()
    }

    /// For the same reason, the most that a tenant may weigh.
    fn largest_weight(&self) -> NonZeroU64 {
        let mut rules = self.plan.resources.values().map(|it| it.rule);
        let is_bounded = rules.any(|rule| rule == Rule::ProportionalShare);
        let weight = if is_bounded { 1_000 } else { 1 << 40 };
        NonZeroU64::new(weight).expect("above zero")
    }

    /// Changes the demand now.
    fn want(&mut self, done: Move, wants: &[(Key, u64)]) {
        self.demand.extend(wants.iter().copied());
        let changes = wants.iter().map(|(key, wants)| Change::Wants(*key, *wants));
        self.step(self.now, Some(done), changes.collect());
    }

    /// Changes the demand of a tenant now, and back after `time`.
    fn want_for(&mut self, done: Move, time: u64, wants: &[(Key, u64)]) {
        let old = wants.iter().map(|(key, _)| (*key, self.demand[key]));
        let old: Vec<_> = old.collect();
        self.want(done, wants);
        self.demand.extend(old.iter().copied());
        let back = old
            .into_iter()
            .map(|(key, wants)| Change::Wants(key, wants));
        let end = self.now + time;
        self.step(end, None, back.collect());
        for (key, _) in wants {
            self.tenants_busy.insert(key.tenant, end);
        }
    }

    /// Does `one` now, or as soon as it can. Without somebody to do it to, it
    /// does nothing.
    fn make(&mut self, one: Move) {
        match one {
            Move::Spike | Move::HugeWants | Move::WakeUp | Move::ComeBack => {
                if let Some(tenant) = self.free_tenant() {
                    self.disturb(one, tenant);
                }
            }
            Move::Arrival => {
                let wants: Vec<_> = std::mem::take(&mut self.arriving).into_iter().collect();
                self.want(one, &wants);
            }
            Move::LeaveWithRelease => self.leave(one, false),
            Move::LeaveWithoutRelease => self.leave(one, true),
            Move::CapacityUp | Move::CapacityDown | Move::NoCapacity => self.resize(one),
            Move::UnknownResource => self.use_unknown(),
            Move::FalseClaim | Move::StaleClaim => self.lie(one),
            Move::ExtremeWeight => {
                let tenants: Vec<_> = self.demand.keys().map(|key| key.tenant).collect();
                if let Some(tenant) = self.one_of(&tenants) {
                    let weight = Change::Weight(tenant, self.largest_weight());
                    self.step(self.now, Some(one), vec![weight]);
                }
            }
            Move::NewWeights => {
                let tenants = self.plan.weights.0.keys();
                let weight = || NonZeroU64::new(self.within(1..10)).expect("at least 1");
                let weights = tenants.map(|it| Change::Weight(*it, weight())).collect();
                self.step(self.now, Some(one), weights);
            }
            Move::Herd => {
                let up = self.random.random_bool(0.5);
                let free = self.free_tenants();
                let mut wants = Vec::new();
                for (&key, &old) in &self.demand {
                    if free.contains(&key.tenant) {
                        let most = self.largest_wants(key.resource);
                        let new = if up {
                            old.saturating_mul(3).min(most)
                        } else {
                            old / 3
                        };
                        wants.push((key, new));
                    }
                }
                if !wants.is_empty() {
                    self.want(one, &wants);
                }
            }
        }
    }

    /// The moves of what one tenant wants.
    fn disturb(&mut self, one: Move, tenant: TenantId) {
        let mut own = self.of_tenant(tenant);
        match one {
            Move::Spike => {
                let factor = self.within(2..21);
                // More of the same work, so more of every resource.
                for (key, wants) in &mut own {
                    let most = self.largest_wants(key.resource);
                    *wants = wants.saturating_mul(factor).min(most);
                }
                let time = self.within(SECOND..3 * self.refresh);
                self.want_for(one, time, &own);
            }
            Move::HugeWants => {
                let (key, _) = own[self.random.random_range(0..own.len())];
                let huge = self.huge(key);
                if self.random.random_bool(0.7) {
                    let time = self.within(SECOND..3 * self.refresh);
                    self.want_for(one, time, &huge);
                } else {
                    self.want(one, &huge);
                }
            }
            Move::WakeUp => {
                let asleep = own.iter().map(|(key, _)| Change::Wants(*key, 0));
                self.step(self.now, None, asleep.collect());
                let end = self.now + slowest(3 * self.lease) + self.within(0..self.refresh);
                // The work that it did before, but so much that one client
                // wants all of a resource: more than the share of the tenant.
                let factor = own.iter().filter_map(|(key, wants)| {
                    let planned = self.plan.resources.get(&key.resource)?;
                    let is_used = *wants > 0 || planned.rule != Rule::Drf;
                    is_used.then(|| planned.capacity.div_ceil((*wants).max(1)))
                });
                let factor = factor.min().unwrap_or(1) * self.within(1..4);
                let mut awake = Vec::new();
                for (key, wants) in own {
                    let most = self.largest_wants(key.resource);
                    // A tenant that needs nothing of a resource of a group still
                    // needs nothing.
                    let is_grouped = self.plan.group().contains(&key.resource);
                    let least = u64::from(!is_grouped);
                    let wants = wants.max(least).saturating_mul(factor).min(most);
                    self.demand.insert(key, wants);
                    awake.push(Change::Wants(key, wants));
                }
                self.step(end, Some(one), awake);
                self.tenants_busy.insert(tenant, end);
            }
            _ => {
                let mut changes = Vec::new();
                for (key, wants) in own {
                    let silently = false;
                    changes.push(Change::Leave { key, silently });
                    changes.push(Change::Wants(key, wants));
                }
                self.step(self.now, Some(one), changes);
            }
        }
    }

    /// A tenant leaves, unless it is the last one.
    fn leave(&mut self, one: Move, silently: bool) {
        let Some(tenant) = self.free_tenant() else {
            return;
        };
        let own = self.of_tenant(tenant);
        if own.len() == self.demand.len() {
            return;
        }
        let leave = |(key, _)| Change::Leave { key, silently };
        self.demand.retain(|key, _| key.tenant != tenant);
        self.step(self.now, Some(one), own.into_iter().map(leave).collect());
    }

    fn resize(&mut self, one: Move) {
        let Some(resource) = self.free_resource() else {
            return;
        };
        let old = self.capacities[&resource];
        let new = match one {
            Move::CapacityUp => old * self.within(11..40) / 10 + 1,
            Move::CapacityDown => old * self.within(10..90) / 100,
            _ => 0,
        };
        self.capacities.insert(resource, new);
        let changes = vec![Change::Capacity(resource, new)];
        self.step(self.now, Some(one), changes);
        // Sometimes it never comes back.
        if one == Move::NoCapacity && self.random.random_bool(0.8) {
            let end = self.now + self.within(SECOND..2 * self.lease);
            self.capacities.insert(resource, old);
            self.step(end, None, vec![Change::Capacity(resource, old)]);
            self.resources_busy.insert(resource, end);
        }
    }

    fn use_unknown(&mut self) {
        let Some(tenant) = self.free_tenant() else {
            return;
        };
        let own = self.of_tenant(tenant);
        let (key, _) = own[self.random.random_range(0..own.len())];
        let key = Key {
            resource: UNKNOWN,
            ..key
        };
        self.want(Move::UnknownResource, &[(key, self.within(1..1_000))]);
        if self.random.random_bool(0.5) {
            self.demand.remove(&key);
            let end = self.now + self.within(SECOND..2 * self.refresh);
            let silently = false;
            self.step(end, None, vec![Change::Leave { key, silently }]);
            self.tenants_busy.insert(tenant, end);
        }
    }

    /// A lie does the most in learning mode, so many are told there.
    fn lie(&mut self, one: Move) {
        let clients: Vec<_> = self.demand.keys().map(|key| key.client).collect();
        let Some(client) = self.one_of(&clients) else {
            return;
        };
        let capacities: Vec<_> = self.capacities.values().copied().collect();
        let capacity = self.one_of(&capacities).unwrap_or(0);
        let claims = [0, capacity / 2, 2 * capacity, u64::MAX];
        let claim = match one {
            Move::StaleClaim => Claim::Stale,
            _ => Claim::False(self.one_of(&claims).unwrap_or(0)),
        };
        let at = if self.random.random_bool(0.5) {
            self.within(0..self.lease)
        } else {
            self.now
        };
        self.step(at, Some(one), vec![Change::Claim(client, claim)]);
    }
}
