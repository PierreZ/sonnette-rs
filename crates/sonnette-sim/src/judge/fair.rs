//! I7 and I9: fair shares, soon. And the numbers of a run that have no bound.

use std::collections::{BTreeMap, BTreeSet};

use super::ring::{Lists, Moved, moved, two_owners};
use super::{Grants, Resource, Resources, SECOND, red, slowest};
use crate::event::{AllocatorId, ClientId, Event, Key, Member, ResourceId, TenantId, What};
use crate::oracle::{group_ideals, ideals};
use crate::workload::Plan;

/// After so many rounds each client holds its share.
const ROUNDS: u32 = 3;

/// The shortest time between two requests, whatever the grants say
/// (`docs/design/lease-protocol.md`, "When the client asks").
pub(super) const FLOOR: u64 = 5 * SECOND;
/// A request with no answer has failed after the request timeout of 5 s, and
/// the wait after a failure is 60 s at most.
pub(crate) const RETRY: u64 = 65 * SECOND;
/// For a process to wake up and send.
pub(super) const LATE: u64 = SECOND / 10;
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
    /// The longest time in which two allocators both owned a resource by their
    /// lists, and had clients that thought so too.
    pub two_owners: Option<u64>,
    /// The longest time that a list took to all who needed it, in thousandths
    /// of what the design calls safe, where nothing was out twice and no client
    /// lost its lease.
    pub slowest_safe: Option<u64>,
    /// The shortest one where that went wrong.
    pub fastest_unsafe: Option<u64>,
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
        let moves = moved(events, plan);
        let of = |went_well: bool| {
            let moves = moves.iter().filter(move |it| it.went_well() == went_well);
            moves.map(Moved::permille)
        };
        Self {
            two_owners: two_owners(events, plan),
            slowest_safe: of(true).max(),
            fastest_unsafe: of(false).min(),
            peak: run.peak,
            to_fair: run.to_fair,
            in_rounds: run.in_rounds,
            rounding: run.rounding,
            judged: (plan.resources.keys()).all(|it| run.shares.contains_key(&run.place_of(*it)))
                && !plan.resources.is_empty()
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
            two_owners: self.two_owners.max(other.two_owners),
            slowest_safe: self.slowest_safe.max(other.slowest_safe),
            fastest_unsafe: self
                .fastest_unsafe
                .into_iter()
                .chain(other.fastest_unsafe)
                .min(),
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

/// When a client has to ask one allocator.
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
    lists: Lists<'a>,
    /// The allocators that have stopped. The shares wait until they are back, or
    /// until a list gives their resources to others.
    down: BTreeSet<AllocatorId>,
    grants: Grants,
    demand: BTreeMap<Key, u64>,
    /// The keys with a lease in the books of each allocator.
    booked: BTreeSet<(AllocatorId, Key)>,
    held: BTreeMap<Key, u64>,
    /// The latest time at which each of these leases is in use. A frozen client
    /// drops it later.
    in_use: BTreeMap<Key, u64>,
    /// The place in the stream of each request.
    sent: BTreeMap<(ClientId, u64), usize>,
    /// Of each client, by the allocator that it asks.
    askers: BTreeMap<(ClientId, AllocatorId), Asker>,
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
            lists: Lists::new(plan),
            down: BTreeSet::new(),
            grants: Grants::new(plan),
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
        self.lists.follow(event);
        self.grants.follow(event, &self.resources)?;
        self.follow_requests(place, event);
        // The resource whose leases changed.
        let mut touched = None;
        self.follow_allocators(place, event);
        match event.what {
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
            What::RequestSent { client, seq, .. } => {
                let told = self.lies.extract_if(.., |key| key.client == client);
                self.told_lies.extend(told.map(|key| (key, seq)));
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

    /// What the allocators do, and their lists.
    fn follow_allocators(&mut self, place: usize, event: &Event) {
        match event.what {
            What::AllocatorStopped { allocator } => {
                self.down.insert(allocator);
            }
            What::AllocatorBooted { allocator } => {
                self.down.remove(&allocator);
                self.booked.retain(|(it, _)| *it != allocator);
                self.change_all(place, event);
            }
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                let forgotten = (allocator, resource);
                self.booked
                    .retain(|(it, key)| (*it, key.resource) != forgotten);
            }
            What::LeaseLoaded { allocator, key, .. } => {
                self.booked.insert((allocator, key));
            }
            // The rounds start when everybody has the list.
            What::ListPublished { .. } | What::ListSeen { .. } => {
                self.change_all(place, event);
            }
            What::Granted {
                allocator,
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
                self.booked.insert((allocator, key));
                // The allocator does not know the demand yet.
                if self.lists.newest_owner(key.resource) == Some(allocator)
                    && self.demand.get(&key) != Some(&wants)
                {
                    self.restart(place, event, key.resource);
                }
            }
            What::Freed {
                allocator,
                key,
                released,
                ..
            } => {
                self.booked.remove(&(allocator, key));
                // A late release of somebody who is back: the allocator has
                // forgotten what it wants (OQ-S27).
                let is_owner = self.lists.newest_owner(key.resource) == Some(allocator);
                if released && is_owner && self.demand.contains_key(&key) {
                    self.restart(place, event, key.resource);
                }
            }
            _ => {}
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
        for ((client, _), asker) in &self.askers {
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
                self.askers.retain(|(it, _), _| *it != client);
            }
            What::ClientStopped { client } => {
                self.askers.retain(|(it, _), _| *it != client);
            }
            What::ListSeen {
                member: Member::Client(client),
                ..
            } => self.move_keys(client, event.at),
            What::DemandSeen { key, wants } => {
                let Some(asker) = self.asker(key) else {
                    return;
                };
                asker.told.insert(key, (wants, event.at));
            }
            What::RequestSent {
                client,
                seq,
                allocator,
            } => {
                self.sent.insert((client, seq), place);
                let asker = self.askers.entry((client, allocator)).or_default();
                let told = asker.told.iter();
                asker.asked = told.map(|(key, (wants, _))| (*key, *wants)).collect();
                asker.sent = Some(event.at);
                asker.answered = None;
            }
            What::ResponseApplied {
                key, seq, capacity, ..
            } => {
                // The judge `lease` refuses a lease that nobody granted.
                let granted = self.grants.matching(key, seq, capacity).next();
                let interval = granted.map(|it| it.refresh_interval);
                let Some(asker) = self.asker(key) else {
                    return;
                };
                asker.answered = Some(event.at);
                if let Some(interval) = interval {
                    asker.intervals.insert(key, interval);
                }
                asker.interval = asker.intervals.values().min().copied().unwrap_or(0);
            }
            What::LeaseDropped { key } => {
                if let Some(asker) = self.asker(key) {
                    asker.intervals.remove(&key);
                }
            }
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                let Some(asker) = self.asker(key) else {
                    return;
                };
                asker.told.remove(&key);
                asker.asked.remove(&key);
                asker.intervals.remove(&key);
            }
            _ => {}
        }
    }

    /// The requests of the client of `key` to the owner of its resource, by the
    /// list of the client.
    fn asker(&mut self, key: Key) -> Option<&mut Asker> {
        let owner = self
            .lists
            .owner_by(Member::Client(key.client), key.resource)?;
        Some(self.askers.entry((key.client, owner)).or_default())
    }

    /// A client has a new list. What moves is new for its new owner, and an
    /// owner of nothing is forgotten (`docs/design/ring.md`, "The client").
    fn move_keys(&mut self, client: ClientId, at: u64) {
        let askers = self.askers.extract_if(.., |(it, _), _| *it == client);
        let mut before: BTreeMap<_, _> = askers.map(|((_, by), it)| (by, it)).collect();
        let mut keys = Vec::new();
        for (by, asker) in &mut before {
            for (key, (wants, since)) in std::mem::take(&mut asker.told) {
                let asked = asker.asked.remove(&key);
                let interval = asker.intervals.remove(&key);
                keys.push((*by, key, wants, since, asked, interval));
            }
        }
        for (by, key, wants, since, asked, interval) in keys {
            let member = Member::Client(client);
            let Some(owner) = self.lists.owner_by(member, key.resource) else {
                continue;
            };
            let asker = self
                .askers
                .entry((client, owner))
                .or_insert_with(|| before.remove(&owner).unwrap_or_default());
            let stays = owner == by;
            asker
                .told
                .insert(key, (wants, if stays { since } else { at }));
            if let Some(asked) = asked.filter(|_| stays) {
                asker.asked.insert(key, asked);
            }
            if let Some(interval) = interval {
                asker.intervals.insert(key, interval);
            }
        }
    }

    /// The configuration of `resource` at its owner by the newest list, if that
    /// one runs and has it by now.
    fn current(&self, resource: ResourceId) -> Option<&Resource> {
        let owner = self.lists.newest_owner(resource)?;
        if self.down.contains(&owner) {
            return None;
        }
        self.resources.known.get(&(owner, resource))
    }

    fn change_all(&mut self, place: usize, event: &Event) {
        for resource in self.plan.resources.keys().copied() {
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
        let leader = self.place_of(resource);
        let Some(configured) = self.current(resource) else {
            // Nobody serves it now.
            self.shares.remove(&leader);
            return;
        };
        let demand = self.demand.iter().filter(|(key, _)| {
            self.place_of(key.resource) == leader && self.current(key.resource).is_some()
        });
        let demand = demand.map(|(key, wants)| (*key, *wants)).collect();
        let weight = |tenant| self.weights.get(&tenant).copied().unwrap_or(1);
        let (ideals, total) = if self.group.contains(&resource) {
            let members = self.group.iter();
            let capacity = |it: &_| Some((*it, self.current(*it)?.capacity));
            let capacities = members.filter_map(capacity).collect();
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

    /// No round starts before every client has the newest list and the resource is
    /// settled, and while its owner counts a lease of somebody who has left.
    fn wait_until_settled(&mut self, place: usize, event: &Event) {
        let agree = self.lists.clients_agree();
        let resources = self.plan.resources.keys();
        let unsettled = resources.filter(|resource| {
            let owner = self.lists.newest_owner(**resource);
            // Its shares are new when it is back.
            if owner.is_some_and(|owner| self.down.contains(&owner)) {
                return false;
            }
            let mut booked = self.booked.iter();
            let gone = |(by, key): &(AllocatorId, Key)| {
                (Some(*by), key.resource) == (owner, **resource) && !self.demand.contains_key(key)
            };
            let settled = self.current(**resource).map(|it| it.settled);
            !agree || settled.is_none_or(|settled| event.at < settled) || booked.any(gone)
        });
        let unsettled: Vec<_> = unsettled.copied().collect();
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
        if self.current(resource).is_none() {
            return Ok(());
        }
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
        let Some(planned) = self.plan.resources.get(&resource) else {
            return;
        };
        let held = self.held.iter();
        let held = held.filter(|(key, _)| key.resource == resource);
        let held = held.filter(|(key, _)| event.at <= self.in_use[key]);
        let held = held.map(|(_, held)| u128::from(*held)).sum();
        let current = self.current(resource).copied();
        if let Some(current) = current.filter(|it| event.at >= it.settled)
            && self.lists.clients_agree()
        {
            self.ceilings.insert(resource, current.capacity);
            self.forged.remove(&resource);
        }
        let Some(&capacity) = self.ceilings.get(&resource) else {
            return;
        };
        if self.forged.contains(&resource) {
            return;
        }
        if capacity > 0 && planned.rule.respects_capacity() {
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
