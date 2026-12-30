//! I7: fair shares, soon. And the numbers of a run that have no bound.

use std::collections::{BTreeMap, BTreeSet};

use super::{Grants, Resources, SECOND, red, slowest};
use crate::event::{ClientId, Event, Key, ResourceId, TenantId, What};
use crate::oracle::{Ideals, ideals};
use crate::workload::Plan;

/// After so many rounds each client holds its share.
const ROUNDS: u32 = 3;

/// The shortest time between two requests, whatever the grants say
/// (`docs/design/lease-protocol.md`, "When the client asks").
const FLOOR: u64 = 5 * SECOND;
/// A request with no answer has failed after the request timeout of 5 s, and
/// the wait after a failure is 60 s at most.
const RETRY: u64 = 65 * SECOND;
/// For a process to wake up and send.
const LATE: u64 = SECOND / 10;

/// I7: the judge.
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
            judged: !run.shares.is_empty()
                && shares.all(|it| it.rounds >= ROUNDS || it.ideals.clients.is_empty()),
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
            judged: self.judged && other.judged,
        }
    }
}

/// The way of one resource to fair shares.
#[derive(Default)]
struct Shares {
    ideals: Ideals,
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
    resources: Resources,
    grants: Grants,
    demand: BTreeMap<Key, u64>,
    /// The keys with a lease in the books of the allocator.
    booked: BTreeSet<Key>,
    held: BTreeMap<Key, u64>,
    /// The place in the stream of each request.
    sent: BTreeMap<(ClientId, u64), usize>,
    askers: BTreeMap<ClientId, Asker>,
    shares: BTreeMap<ResourceId, Shares>,
    /// The largest capacity of each resource since it was last settled.
    ceilings: BTreeMap<ResourceId, u64>,
    /// The resources of which a client has claimed what it does not hold, until
    /// they are settled again.
    forged: BTreeSet<ResourceId>,
    /// The weight of each tenant now.
    weights: BTreeMap<TenantId, u64>,
    peak: Option<Peak>,
    to_fair: Option<u64>,
    in_rounds: Option<u64>,
}

impl<'a> Run<'a> {
    fn new(plan: &'a Plan) -> Self {
        let weights = plan.weights.0.iter();
        Self {
            plan,
            resources: Resources::default(),
            grants: Grants::default(),
            demand: BTreeMap::new(),
            booked: BTreeSet::new(),
            held: BTreeMap::new(),
            sent: BTreeMap::new(),
            askers: BTreeMap::new(),
            shares: BTreeMap::new(),
            ceilings: BTreeMap::new(),
            forged: BTreeSet::new(),
            weights: weights.map(|(it, weight)| (*it, weight.get())).collect(),
            peak: None,
            to_fair: None,
            in_rounds: None,
        }
    }

    fn follow(&mut self, place: usize, event: &Event) -> Result<(), String> {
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
            // Its lease is worth what it said, and not what was granted.
            What::ClaimForged { key, .. } => {
                self.forged.insert(key.resource);
            }
            What::Granted { key, wants, .. } => {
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
                key, seq, capacity, ..
            } => {
                self.held.insert(key, capacity);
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
        for (client, asker) in &self.askers {
            if let Some(deadline) = asker.deadline().filter(|it| event.at > *it) {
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

    /// The shares of `resource` are others from now on.
    fn change(&mut self, place: usize, event: &Event, resource: ResourceId) {
        let Some(configured) = self.resources.known.get(&resource) else {
            return;
        };
        let demand = self.demand.iter();
        let demand = demand.filter(|(key, _)| key.resource == resource);
        let demand = demand.map(|(key, wants)| (*key, *wants)).collect();
        let weight = |tenant| self.weights.get(&tenant).copied().unwrap_or(1);
        let shares = Shares {
            ideals: ideals(configured.rule, configured.capacity, &demand, weight),
            changed: event.at,
            ..Shares::default()
        };
        self.shares.insert(resource, shares);
        self.restart(place, event, resource);
    }

    /// Counts the rounds of `resource` from the next event on.
    fn restart(&mut self, place: usize, event: &Event, resource: ResourceId) {
        if let Some(shares) = self.shares.get_mut(&resource) {
            shares.counted = event.at;
            shares.rounds = 0;
            shares.from = place + 1;
            shares.waiting = shares.ideals.clients.keys().copied().collect();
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
        let Some(shares) = self.shares.get_mut(&key.resource) else {
            return;
        };
        let sent = self.sent.get(&(key.client, seq));
        if sent.is_some_and(|sent| *sent >= shares.from) && shares.waiting.remove(&key) {
            if !shares.waiting.is_empty() {
                return;
            }
            shares.rounds += 1;
            shares.from = place + 1;
            shares.waiting = shares.ideals.clients.keys().copied().collect();
        }
    }

    /// Compares what is held with the ideal.
    fn look(&mut self, event: &Event, resource: ResourceId) -> Result<(), String> {
        self.measure(event, resource);
        let Some(shares) = self.shares.get_mut(&resource) else {
            return Ok(());
        };
        let mut wrong = None;
        let mut sum = 0;
        for (key, ideal) in &shares.ideals.clients {
            let held = self.held.get(key).copied().unwrap_or(0);
            sum += u128::from(held);
            if held < ideal.least || held > ideal.most {
                wrong = Some(format!("{key:?} holds {held}, and its share is {ideal:?}"));
            }
        }
        if wrong.is_none()
            && let Some((least, most)) = shares.ideals.total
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
