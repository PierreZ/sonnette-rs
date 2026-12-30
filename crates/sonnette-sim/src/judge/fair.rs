//! I7 and I9: fair shares, soon. And the numbers of a run that have no bound.

use std::collections::{BTreeMap, BTreeSet};

use super::{Grants, Resources, SECOND, red, slowest};
use crate::event::{ClientId, Event, Key, ResourceId, TenantId, What};
use crate::oracle::{group_ideals, ideals};
use crate::workload::Plan;

/// After so many rounds each client holds its share.
const ROUNDS: u32 = 3;

/// The shortest time between two requests, whatever the grants say
/// (`docs/design/lease-protocol.md`, "When the client asks").
const FLOOR: u64 = 5 * SECOND;
/// A request with no answer has failed after the request timeout of 5 s, and
/// the wait after a failure is 60 s at most.
pub(crate) const RETRY: u64 = 65 * SECOND;
/// For a process to wake up and send.
const LATE: u64 = SECOND / 10;
/// The same at the end of the faults: a process can have been frozen until then,
/// or its timer delayed.
const THAW: u64 = SECOND;

/// I7 and I9: the judge.
pub(super) fn fair(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut run = Run::new(plan);
    for (place, event) in events.iter().enumerate() {
        run.follow(place, event)?;
    }
    Ok(())
}

/// The largest part of a capacity that was held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peak {
    /// The sum of the leases that the clients held.
    pub held: u128,
    /// The capacity at that time, above zero. After it went down, the old one
    /// until its leases are gone.
    pub capacity: u64,
}

impl Peak {
    /// In thousandths of the capacity, rounded up.
    #[must_use]
    pub fn permille(self) -> u128 {
        (self.held * 1_000).div_ceil(self.capacity.into())
    }
}

/// What a run shows that no judge refuses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measures {
    /// The largest `held / capacity` of a resource whose rule respects the
    /// capacity (`docs/design/invariants.md`, I3).
    pub peak: Option<Peak>,
    /// The longest time from the last change to fair shares, in nanoseconds,
    /// where the judge `fair` spoke.
    pub to_fair: Option<u64>,
    /// The longest time to fair shares from the start of the rounds: without
    /// the wait for leases that had to expire first.
    pub in_rounds: Option<u64>,
    /// How far apart the least and the most are that a client of a group may
    /// hold, where the judge `fair` spoke: in thousandths of what it wants,
    /// rounded up. The rounding of a group is not in units, so a judge that
    /// allows too much of it would prove nothing.
    pub rounding: Option<u64>,
    /// At the end, the judge `fair` had three rounds to speak about each
    /// resource. If not, the run proves nothing about I7.
    pub judged: bool,
}

impl Measures {
    /// Measures a run. Of a run that breaks I7, only what is before the break
    /// counts.
    #[must_use]
    pub fn of(events: &[Event], plan: &Plan) -> Self {
        let mut run = Run::new(plan);
        for (place, event) in events.iter().enumerate() {
            if run.follow(place, event).is_err() {
                break;
            }
        }
        let mut shares = run.shares.values();
        Self {
            peak: run.peak,
            to_fair: run.to_fair,
            in_rounds: run.in_rounds,
            rounding: run.rounding,
            judged: !run.shares.is_empty()
                && shares.all(|it| it.rounds >= ROUNDS || it.ideals.is_empty()),
        }
    }

    /// The worst of both.
    #[must_use]
    pub fn or_worse(self, other: Self) -> Self {
        let peaks = self.peak.into_iter().chain(other.peak);
        Self {
            peak: peaks.max_by(|a, b| {
                let left = a.held * u128::from(b.capacity);
                left.cmp(&(b.held * u128::from(a.capacity)))
            }),
            to_fair: self.to_fair.max(other.to_fair),
            in_rounds: self.in_rounds.max(other.in_rounds),
            rounding: self.rounding.max(other.rounding),
            judged: self.judged && other.judged,
        }
    }
}

/// The way to fair shares of what is shared together: one resource, or a group
/// (I9).
#[derive(Default)]
struct Shares {
    /// The least and the most that each client should hold.
    ideals: BTreeMap<Key, (u64, u64)>,
    /// The same for all of them together, for a resource alone.
    total: Option<(u128, u128)>,
    /// See [`Measures::rounding`]. `None` for a resource alone.
    rounding: Option<u64>,
    /// When the demand, the clients or the capacity last changed.
    changed: u64,
    /// Since when the rounds count: later than the change if a lease had to
    /// expire first.
    counted: u64,
    /// Rounds that are complete since nothing disturbs the shares.
    rounds: u32,
    /// The place in the stream where the current round starts.
    from: usize,
    /// Who has not refreshed in it.
    waiting: BTreeSet<Key>,
    /// Since when each client holds its share.
    fair_since: Option<u64>,
}

/// When a client has to ask.
#[derive(Default)]
struct Asker {
    /// What the client was told that it wants, and when.
    told: BTreeMap<Key, (u64, u64)>,
    /// What it wanted in its last request.
    asked: BTreeMap<Key, u64>,
    /// When it sent that one, and when it got the answer.
    sent: Option<u64>,
    answered: Option<u64>,
    /// The refresh interval of each lease that it holds.
    intervals: BTreeMap<Key, u64>,
    /// The smallest one when it got the last answer. A lease that is given back
    /// later does not change it.
    interval: u64,
}

impl Asker {
    /// The latest time of the next request, on the slowest clock
    /// (`docs/design/lease-protocol.md`, "When the client asks").
    fn deadline(&self) -> Option<u64> {
        let first = self.told.values().map(|(_, since)| *since).min()?;
        let deadline = match (self.sent, self.answered) {
            (None, _) => first,
            (Some(sent), None) => sent + slowest(RETRY),
            (Some(sent), Some(answered)) => {
                let next = answered + slowest(self.interval.max(FLOOR));
                let early = self.told.iter().filter_map(|(key, (wants, since))| {
                    let now = answered.max(*since);
                    match self.asked.get(key) {
                        None => Some(now),
                        Some(asked) if is_large(*asked, *wants) => {
                            Some(now.max(sent + slowest(FLOOR)))
                        }
                        Some(_) => None,
                    }
                });
                early.min().map_or(next, |early| early.min(next))
            }
        };
        // Not while it used nothing.
        Some(deadline.max(first) + LATE)
    }
}

/// Did the demand double, halve, or change from or to zero (OQ-S5)?
fn is_large(before: u64, now: u64) -> bool {
    let (small, large) = (before.min(now), before.max(now));
    small != large && u128::from(large) >= 2 * u128::from(small)
}

/// The whole system, as the stream shows it.
struct Run<'a> {
    plan: &'a Plan,
    /// The resources that are shared together.
    group: BTreeSet<ResourceId>,
    resources: Resources,
    grants: Grants,
    demand: BTreeMap<Key, u64>,
    /// The keys with a lease in the books of the allocator.
    booked: BTreeSet<Key>,
    held: BTreeMap<Key, u64>,
    /// The latest time at which each of these leases is in use. A frozen client
    /// drops it later.
    in_use: BTreeMap<Key, u64>,
    /// The place in the stream of each request.
    sent: BTreeMap<(ClientId, u64), usize>,
    askers: BTreeMap<ClientId, Asker>,
    /// By resource, and for a group by its first one: see [`Self::place_of`].
    shares: BTreeMap<ResourceId, Shares>,
    /// The largest capacity of each resource since it was last settled.
    ceilings: BTreeMap<ResourceId, u64>,
    /// The resources of which a client has claimed what it does not hold, until
    /// they are settled again.
    forged: BTreeSet<ResourceId>,
    /// What each client is about to claim falsely, and the requests that did.
    lies: BTreeSet<Key>,
    told_lies: BTreeSet<(Key, u64)>,
    /// When the judge starts to speak: once the faults are over, at the start
    /// of a run without any. `None` until then.
    quiet_since: Option<u64>,
    /// The weight of each tenant now.
    weights: BTreeMap<TenantId, u64>,
    peak: Option<Peak>,
    to_fair: Option<u64>,
    in_rounds: Option<u64>,
    rounding: Option<u64>,
}

impl<'a> Run<'a> {
    fn new(plan: &'a Plan) -> Self {
        let weights = plan.weights.0.iter();
        Self {
            plan,
            group: plan.group(),
            resources: Resources::default(),
            grants: Grants::default(),
            demand: BTreeMap::new(),
            booked: BTreeSet::new(),
            held: BTreeMap::new(),
            in_use: BTreeMap::new(),
            sent: BTreeMap::new(),
            askers: BTreeMap::new(),
            shares: BTreeMap::new(),
            ceilings: BTreeMap::new(),
            forged: BTreeSet::new(),
            lies: BTreeSet::new(),
            told_lies: BTreeSet::new(),
            quiet_since: plan.faults.is_zero().then_some(0),
            weights: weights.map(|(it, weight)| (*it, weight.get())).collect(),
            peak: None,
            to_fair: None,
            in_rounds: None,
            rounding: None,
        }
    }

    fn follow(&mut self, place: usize, event: &Event) -> Result<(), String> {
        // There are many of them, and a machine changes no lease: a client that
        // its machine refuses holds its share all the same.
        if let What::Clock { .. } | What::Needed { .. } | What::Answered { .. } = event.what {
            return Ok(());
        }
        self.in_time(event)?;
        self.resources.follow(event, self.plan)?;
        self.grants.follow(event, &self.resources)?;
        self.follow_requests(place, event);
        // The resource whose leases changed.
        let mut touched = None;
        match event.what {
            What::AllocatorBooted => {
                self.booked.clear();
                self.shares.clear();
            }
            What::ResourceConfigured {
                resource, capacity, ..
            } => {
                if self.ceilings.get(&resource).is_none_or(|it| *it < capacity) {
                    self.ceilings.insert(resource, capacity);
                }
                self.change(place, event, resource);
            }
            What::DemandChanged { key, wants } => {
                match wants {
                    Some(wants) => self.demand.insert(key, wants),
                    None => self.demand.remove(&key),
                };
                self.change(place, event, key.resource);
            }
            What::ClientBooted { client } => {
                self.held.retain(|key, _| key.client != client);
                self.change_all(place, event);
            }
            What::WeightChanged { tenant, weight } => {
                self.weights.insert(tenant, weight);
                self.change_all(place, event);
            }
            What::ClientStopped { client } => {
                self.held.retain(|key, _| key.client != client);
                self.lies.retain(|key| key.client != client);
            }
            // I7 needs that no message is lost, so nothing before counts.
            What::FaultsEnded => {
                self.quiet_since = Some(event.at);
                self.change_all(place, event);
            }
            What::ClaimForged { key, .. } => {
                self.lies.insert(key);
            }
            What::RequestSent { client, seq } => {
                let told = self.lies.extract_if(.., |key| key.client == client);
                self.told_lies.extend(told.map(|key| (key, seq)));
            }
            What::Granted {
                key,
                wants,
                seq,
                learning,
                ..
            } => {
                // Its lease is worth what it said, and not what an allocator
                // decided. The request can reach an allocator that has started
                // since.
                if learning && self.told_lies.contains(&(key, seq)) {
                    self.forged.insert(key.resource);
                }
                self.booked.insert(key);
                // The allocator does not know the demand yet.
                if self.demand.get(&key) != Some(&wants) {
                    self.restart(place, event, key.resource);
                }
            }
            What::Freed { key, released, .. } => {
                self.booked.remove(&key);
                // A late release of somebody who is back: the allocator has
                // forgotten what it wants (OQ-S27).
                if released && self.demand.contains_key(&key) {
                    self.restart(place, event, key.resource);
                }
            }
            What::ResponseApplied {
                key,
                seq,
                capacity,
                expires_in,
            } => {
                self.held.insert(key, capacity);
                self.in_use.insert(key, event.at + slowest(expires_in));
                self.refreshed(place, key, seq);
                touched = Some(key.resource);
            }
            What::LeaseDropped { key } | What::ReleaseSent { key } | What::LeftSilently { key } => {
                self.held.remove(&key);
                touched = Some(key.resource);
            }
            _ => {}
        }
        self.wait_until_settled(place, event);
        match touched {
            Some(resource) => self.look(event, resource),
            None => Ok(()),
        }
    }

    /// Each client that uses something asks in time, or no round would end.
    fn in_time(&self, event: &Event) -> Result<(), String> {
        let Some(quiet_since) = self.quiet_since else {
            return Ok(());
        };
        // Without a fault, nothing is late at the start.
        let thawed = if quiet_since > 0 {
            quiet_since + THAW
        } else {
            0
        };
        for (client, asker) in &self.askers {
            let deadline = asker.deadline().map(|it| it.max(thawed));
            if let Some(deadline) = deadline.filter(|it| event.at > *it) {
                let why = format!("client {client} had to ask again before {deadline} ns");
                return red(event, why);
            }
        }
        Ok(())
    }

    fn follow_requests(&mut self, place: usize, event: &Event) {
        match event.what {
            What::ClientBooted { client } => {
                self.askers.insert(client, Asker::default());
            }
            What::ClientStopped { client } => {
                self.askers.remove(&client);
            }
            What::DemandSeen { key, wants } => {
                let asker = self.askers.entry(key.client).or_default();
                asker.told.insert(key, (wants, event.at));
            }
            What::RequestSent { client, seq } => {
                self.sent.insert((client, seq), place);
                let asker = self.askers.entry(client).or_default();
                let told = asker.told.iter();
                asker.asked = told.map(|(key, (wants, _))| (*key, *wants)).collect();
                asker.sent = Some(event.at);
                asker.answered = None;
            }
            What::ResponseApplied {
                key, seq, capacity, ..
            } => {
                let asker = self.askers.entry(key.client).or_default();
                asker.answered = Some(event.at);
                // The judge `lease` refuses a lease that nobody granted.
                if let Some(granted) = self.grants.matching(key, seq, capacity).next() {
                    asker.intervals.insert(key, granted.refresh_interval);
                }
                asker.interval = asker.intervals.values().min().copied().unwrap_or(0);
            }
            What::LeaseDropped { key } => {
                let asker = self.askers.entry(key.client).or_default();
                asker.intervals.remove(&key);
            }
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                let asker = self.askers.entry(key.client).or_default();
                asker.told.remove(&key);
                asker.asked.remove(&key);
                asker.intervals.remove(&key);
            }
            _ => {}
        }
    }

    fn change_all(&mut self, place: usize, event: &Event) {
        let all: Vec<_> = self.shares.keys().copied().collect();
        for resource in all {
            self.change(place, event, resource);
        }
    }

    /// Where the shares of `resource` are.
    fn place_of(&self, resource: ResourceId) -> ResourceId {
        match self.group.first() {
            Some(first) if self.group.contains(&resource) => *first,
            _ => resource,
        }
    }

    /// The shares of `resource` are others from now on, and those of its group.
    fn change(&mut self, place: usize, event: &Event, resource: ResourceId) {
        let Some(configured) = self.resources.known.get(&resource) else {
            return;
        };
        let leader = self.place_of(resource);
        let demand = self.demand.iter().filter(|(key, _)| {
            self.place_of(key.resource) == leader
                && self.resources.known.contains_key(&key.resource)
        });
        let demand = demand.map(|(key, wants)| (*key, *wants)).collect();
        let weight = |tenant| self.weights.get(&tenant).copied().unwrap_or(1);
        let (ideals, total) = if self.group.contains(&resource) {
            let known = self.resources.known.iter();
            let members = known.filter(|(it, _)| self.group.contains(it));
            let capacities = members.map(|(it, one)| (*it, one.capacity)).collect();
            let ideals = group_ideals(&capacities, &demand, weight).into_iter();
            let ideals = ideals.map(|(key, it)| (key, (it.least, it.most)));
            (ideals.collect::<BTreeMap<_, _>>(), None)
        } else {
            let all = ideals(configured.rule, configured.capacity, &demand, weight);
            let ideals = all.clients.into_iter();
            let ideals = ideals.map(|(key, it)| (key, (it.least, it.most)));
            (ideals.collect(), all.total)
        };
        let apart = |(key, (least, most)): (&Key, &(u64, u64))| {
            let wants = u128::from(self.demand[key]).max(1);
            let permille = (u128::from(most - least) * 1_000).div_ceil(wants);
            u64::try_from(permille).expect("at most all that it wants")
        };
        let is_group = self.group.contains(&resource);
        let shares = Shares {
            rounding: ideals.iter().filter(|_| is_group).map(apart).max(),
            ideals,
            total,
            changed: event.at,
            ..Shares::default()
        };
        self.shares.insert(leader, shares);
        self.restart(place, event, resource);
    }

    /// Counts the rounds of `resource` and its group from the next event on.
    fn restart(&mut self, place: usize, event: &Event, resource: ResourceId) {
        let leader = self.place_of(resource);
        if let Some(shares) = self.shares.get_mut(&leader) {
            shares.counted = event.at;
            shares.rounds = 0;
            shares.from = place + 1;
            shares.waiting = shares.ideals.keys().copied().collect();
        }
    }

    /// No round starts before the resource is settled, and while the allocator
    /// counts a lease of somebody who has left.
    fn wait_until_settled(&mut self, place: usize, event: &Event) {
        let known = self.resources.known.iter();
        let unsettled = known.filter(|(resource, configured)| {
            let mut booked = self.booked.iter();
            let gone = |key: &Key| key.resource == **resource && !self.demand.contains_key(key);
            event.at < configured.settled || booked.any(gone)
        });
        let unsettled: Vec<_> = unsettled.map(|(resource, _)| *resource).collect();
        for resource in unsettled {
            self.restart(place, event, resource);
        }
    }

    /// A round ends when each client has sent a request in it and applied the
    /// answer.
    fn refreshed(&mut self, place: usize, key: Key, seq: u64) {
        let leader = self.place_of(key.resource);
        let Some(shares) = self.shares.get_mut(&leader) else {
            return;
        };
        let sent = self.sent.get(&(key.client, seq));
        let is_new = self.quiet_since.is_some() && sent.is_some_and(|sent| *sent >= shares.from);
        if is_new && shares.waiting.remove(&key) {
            if !shares.waiting.is_empty() {
                return;
            }
            shares.rounds += 1;
            shares.from = place + 1;
            shares.waiting = shares.ideals.keys().copied().collect();
        }
    }

    /// Compares what is held with the ideal.
    fn look(&mut self, event: &Event, resource: ResourceId) -> Result<(), String> {
        self.measure(event, resource);
        let leader = self.place_of(resource);
        let Some(shares) = self.shares.get_mut(&leader) else {
            return Ok(());
        };
        let mut wrong = None;
        let mut sum = 0;
        for (key, (least, most)) in &shares.ideals {
            let held = self.held.get(key).copied().unwrap_or(0);
            sum += u128::from(held);
            if held < *least || held > *most {
                wrong = Some(format!(
                    "{key:?} holds {held}, and its share is {least} to {most}"
                ));
            }
        }
        if wrong.is_none()
            && let Some((least, most)) = shares.total
            && (sum < least || sum > most)
        {
            wrong = Some(format!(
                "{sum} is held of resource {resource}, not {least} to {most}"
            ));
        }
        let is_judged = shares.rounds >= ROUNDS;
        let Some(wrong) = wrong else {
            let since = *shares.fair_since.get_or_insert(event.at);
            if is_judged {
                self.to_fair = self.to_fair.max(Some(since - shares.changed));
                let in_rounds = since.saturating_sub(shares.counted);
                self.in_rounds = self.in_rounds.max(Some(in_rounds));
                self.rounding = self.rounding.max(shares.rounding);
            }
            return Ok(());
        };
        shares.fair_since = None;
        if is_judged {
            return red(event, format!("after {} rounds, {wrong}", shares.rounds));
        }
        Ok(())
    }

    /// Looks for the largest part of a capacity that is held.
    ///
    /// While leases of a larger capacity can be out, that capacity counts, and
    /// while a false claim can be out, nothing does: that much is no mistake of
    /// the allocator.
    fn measure(&mut self, event: &Event, resource: ResourceId) {
        let Some(configured) = self.resources.known.get(&resource) else {
            return;
        };
        let held = self.held.iter();
        let held = held.filter(|(key, _)| key.resource == resource);
        let held = held.filter(|(key, _)| event.at <= self.in_use[key]);
        let held = held.map(|(_, held)| u128::from(*held)).sum();
        if event.at >= configured.settled {
            self.ceilings.insert(resource, configured.capacity);
            self.forged.remove(&resource);
        }
        let capacity = self.ceilings[&resource];
        if self.forged.contains(&resource) {
            return;
        }
        if capacity > 0 && configured.rule.respects_capacity() {
            let now = Measures {
                peak: Some(Peak { held, capacity }),
                ..Measures::default()
            };
            let before = Measures {
                peak: self.peak,
                ..Measures::default()
            };
            self.peak = before.or_worse(now).peak;
        }
    }
}
