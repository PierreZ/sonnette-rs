//! The judges: one per invariant of `docs/design/invariants.md`, each a pure
//! function of the event stream and the plan.
//!
//! - **books** (I1): outside learning mode a grant is at most what the others
//!   leave, and the books of a settled resource are at most its capacity.
//! - **lease** (I2): a client uses only leases that were granted to it, and
//!   none that the allocator can count as free.
//! - **expiry** (I4): after a lease only the fallback of the configured mode
//!   admits work.
//! - **limit** (I5): a client admits no more than its limit and one burst.
//! - **learning** (I6): learning mode gives back what clients say they hold,
//!   and lasts as long as configured.
//! - **claim** (I6): a client says that it holds what it holds, also to a new owner.
//! - **fair** (I7, I9): clients ask in time, and three rounds after the last
//!   change each one holds its share, of a resource alone or of a whole group.
//! - **answer** (I10, I11): each answer to a piece of work is the one that the
//!   quotas and the machine have to give, and a refusal took nothing.
//! - **relief** (I11): the usage of a machine that limits goes back under the
//!   limit in time.
//! - **owner** (O1, O4): only the owner of a resource grants it, and one lease
//!   after the lists agree every lease is from the owner by the newest one.
//! - **move** (O4): a list that travels fast enough puts nothing out twice, and
//!   costs no client its lease.
//!
//! - **above** (T1, T3): no lease outlasts the one above it, and while a machine
//!   uses a lease, every allocator above counts it.
//! - **shortfall** (T4): what a node has given out above its capacity is gone one
//!   lease later.
//!
//! On a ring and in a tree, I1 and I6 are about each allocator apart. For a node of
//! a tree, **books** has T2 in place of I1. **fair** compares the tenants there with
//! those of one flat allocator, and counts three rounds for each level. With both, the
//! rules of a ring are about the roots and those who ask them.
//!
//! With stored leases, a load carries on what the earlier owner had, and the same
//! judges check it (`docs/design/failover.md`, "Stored leases"):
//!
//! - **books**: the leases of a load are those that an owner had decided, at its
//!   last answer or later.
//! - **lease**: a client uses only leases whose answer left, and none that a new
//!   owner does not know.
//! - **learning**: a load is complete only after a learning mode.
//! - **owner**: an allocator that was replaced answers nothing, and no load is with
//!   an older list than the last one.
//! - **move**: nothing is out twice, however slow the list is.
//!
//! [`Measures`] has the numbers that have no bound (I3).
//!
//! The rules are written a second time here, from the design: nothing of the
//! crates under test is used. All times are of the world. Where a rule is
//! about the clock of a process, the judge allows what the slowest or the
//! fastest clock of the simulation can do, and no more.

mod claim;
mod fair;
mod machine;
mod ring;
mod soon;
mod stored;
mod tree;

use std::collections::BTreeMap;

use moonpool_sim::ClockModel;

pub(crate) use self::ring::{Moved, moved, safe_spread, two_owners};
use self::stored::Stored;
pub(crate) use fair::RETRY;
pub use fair::{Measures, Peak};
pub use tree::TreeMeasures;

use crate::event::{AllocatorId, Event, Key, Mode, ResourceId, What};
use crate::oracle::Rule;
use crate::system::Judge;
use crate::tree::{node_of, own_entry};
use crate::workload::Plan;

/// What a campaign asks of each run beside [`ALL`]: that the judge `fair` had its three
/// rounds, and that the shares were fair soon after the last change.
pub const OF_CAMPAIGNS: &[Judge] = &[Judge {
    name: "soon",
    check: soon::soon,
}];

/// Every judge. A seed is green when each one accepts its stream.
pub const ALL: &[Judge] = &[
    Judge {
        name: "books",
        check: books,
    },
    Judge {
        name: "lease",
        check: lease,
    },
    Judge {
        name: "expiry",
        check: expiry,
    },
    Judge {
        name: "limit",
        check: limit,
    },
    Judge {
        name: "learning",
        check: learning,
    },
    Judge {
        name: "claim",
        check: claim::claim,
    },
    Judge {
        name: "fair",
        check: fair::fair,
    },
    Judge {
        name: "answer",
        check: machine::answer,
    },
    Judge {
        name: "relief",
        check: machine::relief,
    },
    Judge {
        name: "owner",
        check: ring::owner,
    },
    Judge {
        name: "move",
        check: ring::safe,
    },
    Judge {
        name: "above",
        check: tree::above,
    },
    Judge {
        name: "shortfall",
        check: tree::shortfall,
    },
];

/// One million: rate errors are in parts per million.
const ONE: u128 = 1_000_000;
/// The rate of the fastest clock of the simulation. The bound on the error is
/// also what a client assumes by default (OQ-S3).
const FAST: u128 = ONE + ClockModel::MAX_RATE_ERROR_PPM as u128;
/// The rate of the slowest one.
const SLOW: u128 = ONE - ClockModel::MAX_RATE_ERROR_PPM as u128;
const SECOND: u64 = 1_000_000_000;

/// The longest time of the world that `time` takes on the clock of a process.
pub(crate) fn slowest(time: u64) -> u64 {
    let world = (u128::from(time) * ONE).div_ceil(SLOW);
    u64::try_from(world).expect("a run lasts less than 584 years")
}

/// Whether a clock can have advanced by `local` at most in `world`. A clock
/// shows whole nanoseconds, which hides less than one.
fn can_be_within(world: u64, local: u64) -> bool {
    u128::from(world) * SLOW < (u128::from(local) + 1) * ONE
}

fn red<T>(event: &Event, why: impl std::fmt::Display) -> Result<T, String> {
    Err(format!("{why}, at {} ns: {:?}", event.at, event.what))
}

/// What an allocator does with a resource.
#[derive(Clone, Copy)]
struct Resource {
    rule: Rule,
    capacity: u64,
    lease_length: u64,
    /// Learning mode counts from here: from the boot of the allocator, or from
    /// the moment when it took the resource over.
    started: u64,
    /// How long learning mode lasts. A later configuration does not
    /// change it.
    learning: u64,
    /// The resource is settled from then on.
    settled: u64,
}

/// The resources, as the stream configures them.
#[derive(Default)]
struct Resources {
    /// When each allocator started.
    booted: BTreeMap<AllocatorId, u64>,
    /// When it took over a resource, on a ring.
    gained: BTreeMap<(AllocatorId, ResourceId), u64>,
    known: BTreeMap<(AllocatorId, ResourceId), Resource>,
    /// Whether what it has just loaded is complete, until the configuration comes.
    loaded: BTreeMap<(AllocatorId, ResourceId), bool>,
    /// Each resource at the last allocator that loaded it, also when that one is
    /// gone.
    last: BTreeMap<ResourceId, Resource>,
    stored: Stored,
}

impl Resources {
    fn follow(&mut self, event: &Event, plan: &Plan) -> Result<(), String> {
        self.stored.follow(event);
        match event.what {
            What::AllocatorBooted { allocator } => {
                self.booted.insert(allocator, event.at);
                self.gained.retain(|(it, _), _| *it != allocator);
                self.known.retain(|(it, _), _| *it != allocator);
            }
            What::ResourceGained {
                allocator,
                resource,
            } => {
                self.gained.insert((allocator, resource), event.at);
            }
            What::ResourceLoaded {
                allocator,
                resource,
                complete,
                ..
            } => {
                self.gained.insert((allocator, resource), event.at);
                self.loaded.insert((allocator, resource), complete);
            }
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                self.gained.remove(&(allocator, resource));
                self.known.remove(&(allocator, resource));
            }
            What::ResourceConfigured {
                allocator,
                resource,
                capacity,
                lease_length,
                learning_mode_duration,
                ..
            } => {
                let Some(planned) = plan.resources.get(&resource) else {
                    return red(event, "the plan has no such resource");
                };
                let place = (allocator, resource);
                let booted = self.booted.get(&allocator).copied().unwrap_or(0);
                let started = self.gained.get(&place).copied().unwrap_or(booted);
                let before = self.known.get(&place);
                // One that is taken over learns for one lease at least.
                let least = if self.gained.contains_key(&place) {
                    lease_length
                } else {
                    0
                };
                let is_complete = self.loaded.remove(&place) == Some(true);
                let learning = if is_complete {
                    0
                } else {
                    learning_mode_duration.max(least)
                };
                let learning = before.map_or(learning, |it| it.learning);
                // A lease of the old configuration can still be out.
                let longest = before.map_or(0, |it| it.lease_length).max(lease_length);
                let window = slowest(2 * longest);
                // Complete leases are the books of the earlier owner, so what was
                // settled when they were saved still is.
                let earlier = self.last.get(&resource).filter(|earlier| {
                    let saved = self.stored.saved_at(resource);
                    let was_settled = saved.is_some_and(|it| it >= earlier.settled);
                    let is_owner = self.stored.holds(allocator, resource);
                    is_complete && is_owner && was_settled && capacity >= earlier.capacity
                });
                let settled = match before {
                    None if let Some(earlier) = earlier => earlier.settled,
                    None => event.at.max(started + slowest(learning)) + window,
                    Some(it) if capacity < it.capacity => it.settled.max(event.at + window),
                    Some(it) => it.settled,
                };
                let configured = Resource {
                    rule: planned.rule,
                    capacity,
                    lease_length,
                    started,
                    learning,
                    settled,
                };
                self.known.insert(place, configured);
                if self.stored.holds(allocator, resource) {
                    self.last.insert(resource, configured);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// On the allocator that did something with it.
    fn of(&self, event: &Event, allocator: AllocatorId, key: Key) -> Result<Resource, String> {
        match self.known.get(&(allocator, key.resource)) {
            Some(resource) => Ok(*resource),
            None => red(event, "the resource is not configured"),
        }
    }
}

/// The sum of these leases of the allocator.
fn sum_of(
    leases: &BTreeMap<(AllocatorId, Key), u64>,
    allocator: AllocatorId,
    is_in: impl Fn(Key) -> bool,
) -> u128 {
    let of = leases.iter();
    let of = of.filter(|((by, key), _)| *by == allocator && is_in(*key));
    of.map(|(_, has)| u128::from(*has)).sum()
}

/// I1.
fn books(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut resources = Resources::default();
    let mut leases: BTreeMap<(AllocatorId, Key), u64> = BTreeMap::new();
    let mut stored = Stored::default();
    // What each node holds from its parent.
    let mut capacities: BTreeMap<Key, u64> = BTreeMap::new();
    for event in events {
        resources.follow(event, plan)?;
        let loaded = stored.follow(event).unwrap_or_default();
        if let Some((key, has)) = loaded.wrong.first() {
            let why = format!("{key:?} has {has:?} in the storage, which no owner decided");
            return red(event, why);
        }
        match event.what {
            What::LeaseLoaded {
                allocator,
                key,
                capacity,
            } => {
                leases.insert((allocator, key), capacity);
            }
            // The books that it loaded, or that it has.
            What::ResourceConfigured {
                allocator,
                resource,
                capacity,
                ..
            } => {
                let known = resources.known[&(allocator, resource)];
                let sum = sum_of(&leases, allocator, |it| it.resource == resource);
                let is_settled = known.rule.respects_capacity() && event.at >= known.settled;
                if is_settled && sum > capacity.into() {
                    return red(event, format!("a settled resource with books of {sum}"));
                }
            }
            What::ClientBooted { client } => capacities.retain(|key, _| key.client != client),
            What::LeaseDropped { key } => _ = capacities.remove(&key),
            What::ResponseApplied { key, capacity, .. } if node_of(key.client).is_some() => {
                capacities.insert(key, capacity);
            }
            What::Waited {
                allocator,
                key,
                booked,
                ..
            } => _ = leases.insert((allocator, key), booked),
            What::AllocatorBooted { allocator } => leases.retain(|(it, _), _| *it != allocator),
            What::ResourceGivenUp {
                allocator,
                resource,
            } => leases.retain(|(it, key), _| (*it, key.resource) != (allocator, resource)),
            What::Freed { allocator, key, .. } => {
                leases.remove(&(allocator, key));
            }
            What::Granted {
                allocator,
                key,
                capacity: granted,
                learning,
                books,
                ..
            } => {
                let resource = resources.of(event, allocator, key)?;
                leases.remove(&(allocator, key));
                let others = sum_of(&leases, allocator, |it| it.resource == key.resource);
                leases.insert((allocator, key), granted);
                let sum = others + u128::from(granted);
                if sum != books {
                    return red(event, format!("the leases add up to {sum}"));
                }
                if !resource.rule.respects_capacity() {
                    continue;
                }
                if plan.is_node(allocator) {
                    // T2. Its capacity is a lease for each tenant. The rest of T2
                    // follows: the books grow with a grant only.
                    let own = own_entry(allocator, key);
                    let capacity = capacities.get(&own).copied().unwrap_or(0);
                    let others = sum_of(&leases, allocator, |it| {
                        (it.tenant, it.resource) == (key.tenant, key.resource) && it != key
                    });
                    let available = u128::from(capacity).saturating_sub(others);
                    if !learning && u128::from(granted) > available {
                        let why = format!("a grant above the {available} left to the tenant");
                        return red(event, why);
                    }
                    continue;
                }
                let capacity = u128::from(resource.capacity);
                let available = capacity.saturating_sub(others);
                if !learning && u128::from(granted) > available {
                    return red(event, format!("a grant above the {available} available"));
                }
                if event.at >= resource.settled && sum > capacity {
                    return red(
                        event,
                        format!("the books of a settled resource are above {capacity}"),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// A grant, for the client that applies it.
#[derive(Clone, Copy)]
struct Granted {
    by: AllocatorId,
    at: u64,
    capacity: u64,
    safe_capacity: Option<u64>,
    lease_length: u64,
    refresh_interval: u64,
}

impl Granted {
    /// When it ends on the fastest clock.
    fn end(&self) -> u64 {
        let length = u128::from(self.lease_length) * ONE / FAST;
        self.at + u64::try_from(length).expect("not longer than on the clock")
    }
}

/// Every grant that a client can have got so far.
struct Grants {
    /// The allocators save their leases, so a grant leaves later than it is
    /// decided, or never.
    is_stored: bool,
    /// By key and `seq`. A request that arrived twice has two.
    sent: BTreeMap<(Key, u64), Vec<Granted>>,
    /// Those that are decided, and whose response has not left.
    decided: Vec<(Key, u64, Granted)>,
}

impl Grants {
    fn new(plan: &Plan) -> Self {
        Self {
            is_stored: plan.storage.is_some(),
            sent: BTreeMap::new(),
            decided: Vec::new(),
        }
    }

    fn follow(&mut self, event: &Event, resources: &Resources) -> Result<(), String> {
        match event.what {
            What::Granted {
                allocator,
                key,
                seq,
                capacity,
                safe_capacity,
                lease_length,
                refresh_interval,
                ..
            } => {
                let resource = resources.of(event, allocator, key)?;
                if lease_length > resource.lease_length {
                    return red(event, "a lease longer than the configured one");
                }
                let granted = Granted {
                    by: allocator,
                    at: event.at,
                    capacity,
                    safe_capacity,
                    lease_length,
                    refresh_interval,
                };
                if self.is_stored {
                    self.decided.push((key, seq, granted));
                } else {
                    self.sent.entry((key, seq)).or_default().push(granted);
                }
            }
            What::ResponseSent {
                allocator,
                client,
                seq,
            } => {
                let is_this = |(key, of, granted): &mut (Key, u64, Granted)| {
                    (granted.by, key.client, *of) == (allocator, client, seq)
                };
                for (key, seq, granted) in self.decided.extract_if(.., is_this) {
                    self.sent.entry((key, seq)).or_default().push(granted);
                }
            }
            What::ResponseWithheld {
                allocator,
                client,
                seq,
            } => self.decided.retain(|(key, of, granted)| {
                (granted.by, key.client, *of) != (allocator, client, seq)
            }),
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                let is_other = |(key, _, granted): &(Key, u64, Granted)| {
                    (granted.by, key.resource) != (allocator, resource)
                };
                self.decided.retain(is_other);
            }
            What::AllocatorStopped { allocator } => {
                self.decided
                    .retain(|(_, _, granted)| granted.by != allocator);
            }
            _ => {}
        }
        Ok(())
    }

    /// The grants that an applied lease can come from, the oldest first.
    fn matching(&self, key: Key, seq: u64, capacity: u64) -> impl Iterator<Item = &Granted> {
        let grants = self.sent.get(&(key, seq)).into_iter().flatten();
        grants.filter(move |granted| granted.capacity == capacity)
    }
}

/// Whether a lease that was granted `since` ago, and that ends in `expires_in`
/// on the clock of the client, ends before the allocator can free it: also if
/// the client has the slowest clock and the allocator the fastest one.
fn ends_in_time(since: u64, expires_in: u64, lease_length: u64) -> bool {
    // since + expires_in / slow <= lease_length / fast, without a division. A
    // clock shows whole nanoseconds, at the request and at the response.
    let in_use = u128::from(since) * SLOW + u128::from(expires_in) * ONE;
    in_use * FAST <= (u128::from(lease_length) * SLOW + 2 * FAST) * ONE
}

/// I2.
fn lease(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut resources = Resources::default();
    let mut grants = Grants::new(plan);
    let mut held: BTreeMap<Key, Granted> = BTreeMap::new();
    // Of the leases that a node had without a break, the one that ends last. It
    // keeps that end (D24), and its parent does so too.
    let mut longest: BTreeMap<Key, Granted> = BTreeMap::new();
    // When each allocator last freed a lease of each key because it expired.
    let mut freed: BTreeMap<(AllocatorId, Key), u64> = BTreeMap::new();
    let mut stored = Stored::default();
    // When the owner that loaded each resource last freed a lease, whoever granted
    // it, or did not know it.
    let mut free: BTreeMap<Key, u64> = BTreeMap::new();
    for event in events {
        resources.follow(event, plan)?;
        grants.follow(event, &resources)?;
        let loaded = stored.follow(event).unwrap_or_default();
        free.extend(loaded.unknown.into_iter().map(|key| (key, event.at)));
        match event.what {
            What::ClientBooted { client } => {
                held.retain(|key, _| key.client != client);
                longest.retain(|key, _| key.client != client);
            }
            What::LeaseDropped { key } | What::ReleaseSent { key } | What::LeftSilently { key } => {
                held.remove(&key);
                longest.remove(&key);
            }
            What::Freed {
                allocator,
                key,
                released: false,
                ..
            } => {
                freed.insert((allocator, key), event.at);
                if stored.holds(allocator, key.resource) {
                    free.insert(key, event.at);
                }
            }
            What::ResponseApplied {
                key,
                seq,
                capacity,
                expires_in,
            } => {
                let is_in_time = |granted: &Granted| {
                    ends_in_time(event.at - granted.at, expires_in, granted.lease_length)
                };
                // The client counts from its request, which is before the oldest
                // grant that answers it. But a node can answer a request that
                // arrives twice with two lengths, and this lease is then of the
                // first one that is long enough.
                let mut matching = grants.matching(key, seq, capacity).peekable();
                let Some(&oldest) = matching.peek() else {
                    return red(event, "nobody granted this lease");
                };
                let is_long_enough = |it: &&Granted| {
                    is_in_time(&Granted {
                        at: oldest.at,
                        ..**it
                    })
                };
                let granted = matching.find(is_long_enough);
                let is_node = node_of(key.client).is_some();
                let before = longest.get(&key).filter(|_| is_node);
                if granted.is_none() && !before.is_some_and(is_in_time) {
                    return red(
                        event,
                        format!("a lease granted at {} ns ends too late", oldest.at),
                    );
                }
                let granted = granted.unwrap_or(oldest);
                held.insert(key, *granted);
                let last = longest.entry(key).or_insert(*granted);
                if last.end() <= granted.end() {
                    *last = *granted;
                }
            }
            What::Admitted {
                key, leased: true, ..
            } => {
                let Some(granted) = held.get(&key) else {
                    return red(event, "work on a lease that the client does not hold");
                };
                // What the two sides did, whatever their clocks.
                let freed = freed.get(&(granted.by, key));
                if freed.is_some_and(|at| *at > granted.at) {
                    return red(event, "work on a lease that the allocator has freed");
                }
                if free.get(&key).is_some_and(|at| *at > granted.at) {
                    return red(event, "work on a lease that the new owner does not count");
                }
                // What a faster clock of the allocator could have done.
                let since = u128::from(event.at - granted.at);
                if since * FAST > u128::from(granted.lease_length) * ONE {
                    return red(
                        event,
                        format!("work on a lease granted at {} ns, now free", granted.at),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What a limit has let through: a token bucket on the fastest clock.
///
/// It holds one second of the limit, and a lower limit drops the tokens above
/// its size (`docs/design/lease-protocol.md`, "How the client enforces a
/// grant"). So it admits at most one burst and the integral of the limit over
/// every interval.
#[derive(Clone, Copy)]
struct Bucket {
    limit: u64,
    /// In units × nanoseconds × millionths.
    tokens: u128,
    at: u64,
}

impl Bucket {
    fn size(limit: u64) -> u128 {
        u128::from(limit) * u128::from(SECOND) * ONE
    }

    fn empty(at: u64, limit: u64) -> Self {
        let tokens = 0;
        Self { limit, tokens, at }
    }

    fn full(at: u64, limit: u64) -> Self {
        let tokens = Self::size(limit);
        Self { limit, tokens, at }
    }

    /// Lets the tokens arrive until `at`, at a rate of `limit`.
    fn fill(&mut self, at: u64, limit: u64) {
        let elapsed = u128::from(at.saturating_sub(self.at));
        self.tokens += u128::from(limit) * elapsed * FAST;
        self.at = self.at.max(at);
    }

    fn set_limit(&mut self, at: u64, limit: u64) {
        self.fill(at, self.limit);
        self.tokens = self.tokens.min(Self::size(self.limit.min(limit)));
        self.limit = limit;
    }

    /// Takes `amount`, or returns false.
    fn take(&mut self, at: u64, amount: u64) -> bool {
        self.fill(at, self.limit);
        self.tokens = self.tokens.min(Self::size(self.limit));
        // A clock shows whole nanoseconds, so a client can count one too many,
        // at the start and at the end.
        let rounding = u128::from(self.limit) * 2 * ONE;
        let cost = Self::size(amount);
        let enough = cost <= self.tokens + rounding;
        self.tokens = self.tokens.saturating_sub(cost);
        enough
    }
}

/// What the judge of the fallback knows of one key of a client.
#[derive(Default)]
struct Fallback {
    /// What the program told the client that it wants.
    wants: u64,
    /// The safe capacity of the last response: of each grant that it can be.
    /// Empty before the first one.
    safe: Vec<Option<u64>>,
    /// When the lease was applied, and the time that it had left.
    lease: Option<(u64, u64)>,
    /// What the fallback has let through since it began.
    bucket: Option<Bucket>,
}

impl Fallback {
    fn allows(&self, mode: Mode, limit: Option<u64>) -> bool {
        match mode {
            Mode::Pessimistic => limit == Some(0),
            Mode::Optimistic => limit == Some(self.wants),
            Mode::Safe if self.safe.is_empty() => limit == Some(0),
            Mode::Safe => self.safe.iter().any(|it| limit == Some(it.unwrap_or(0))),
        }
    }
}

/// I4.
fn expiry(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut resources = Resources::default();
    let mut grants = Grants::new(plan);
    let mut keys: BTreeMap<Key, Fallback> = BTreeMap::new();
    for event in events {
        resources.follow(event, plan)?;
        grants.follow(event, &resources)?;
        match event.what {
            What::ClientBooted { client } => keys.retain(|key, _| key.client != client),
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                keys.remove(&key);
            }
            What::DemandSeen { key, wants } => {
                let state = keys.entry(key).or_default();
                state.wants = wants;
                if let Some(bucket) = &mut state.bucket
                    && plan.modes.get(&key.client) == Some(&Mode::Optimistic)
                {
                    bucket.set_limit(event.at, wants);
                }
            }
            What::ResponseApplied {
                key,
                seq,
                capacity,
                expires_in,
            } => {
                let state = keys.entry(key).or_default();
                let matching = grants.matching(key, seq, capacity);
                state.safe = matching.map(|granted| granted.safe_capacity).collect();
                state.lease = Some((event.at, expires_in));
                state.bucket = None;
            }
            What::ResponseExpired { key, seq } => {
                let state = keys.entry(key).or_default();
                let Some(granted) = grants.sent.get(&(key, seq)) else {
                    return red(event, "nobody granted this lease");
                };
                state.safe = granted.iter().map(|it| it.safe_capacity).collect();
            }
            What::LeaseDropped { key } => keys.entry(key).or_default().lease = None,
            What::FallbackEntered { key, mode, limit } => {
                let state = keys.entry(key).or_default();
                if plan.modes.get(&key.client) != Some(&mode) {
                    return red(event, "not the configured fallback mode");
                }
                let Some(rate) = limit.filter(|_| state.allows(mode, limit)) else {
                    return red(event, "not the limit of this fallback mode");
                };
                state.bucket = Some(Bucket::full(event.at, rate));
            }
            What::Admitted { key, amount, .. } => {
                let state = keys.entry(key).or_default();
                if let Some((applied, expires_in)) = state.lease {
                    if !can_be_within(event.at - applied, expires_in) {
                        return red(event, "work on a lease that has expired");
                    }
                    continue;
                }
                let Some(bucket) = &mut state.bucket else {
                    return red(event, "work with neither a lease nor a fallback");
                };
                if !bucket.take(event.at, amount) {
                    return red(
                        event,
                        format!("work above the fallback limit of {}", bucket.limit),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What the judge of the limit knows of one key of a client.
struct Limited {
    /// `None` while there is no limit.
    bucket: Option<Bucket>,
    /// The first moment at which the lease can have expired. From there to the
    /// event that says so, the limit of the fallback can be in force already.
    expiry: Option<u64>,
    /// The fallback limit is what the client wants.
    follows_wants: bool,
}

/// I5.
fn limit(events: &[Event], _: &Plan) -> Result<(), String> {
    let mut keys: BTreeMap<Key, Limited> = BTreeMap::new();
    for event in events {
        let at = event.at;
        match event.what {
            What::ClientBooted { client } => keys.retain(|key, _| key.client != client),
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                keys.remove(&key);
            }
            What::DemandSeen { key, wants } => {
                if let Some(state) = keys.get_mut(&key)
                    && state.follows_wants
                    && let Some(bucket) = &mut state.bucket
                {
                    bucket.set_limit(at, wants);
                }
            }
            What::ResponseApplied {
                key,
                capacity,
                expires_in,
                ..
            } => {
                let before = keys.remove(&key).and_then(|state| state.bucket);
                let mut bucket = before.unwrap_or(Bucket::empty(at, capacity));
                bucket.set_limit(at, capacity);
                let soonest = u128::from(expires_in) * ONE / FAST;
                let soonest = u64::try_from(soonest).expect("not longer than on the clock");
                let state = Limited {
                    bucket: Some(bucket),
                    expiry: Some(at + soonest),
                    follows_wants: false,
                };
                keys.insert(key, state);
            }
            What::FallbackEntered { key, mode, limit } => {
                let before = keys.remove(&key);
                let expiry = before.as_ref().and_then(|state| state.expiry);
                let bucket = limit.map(|limit| {
                    // A new bucket is empty (OQ-S23).
                    let old = before.and_then(|state| state.bucket);
                    let mut bucket = old.unwrap_or(Bucket::empty(at, limit));
                    if let Some(expiry) = expiry.filter(|expiry| *expiry < at) {
                        bucket.fill(expiry, bucket.limit);
                        bucket.fill(at, bucket.limit.max(limit));
                        bucket.limit = limit;
                        bucket.tokens = bucket.tokens.min(Bucket::size(limit));
                    }
                    bucket.set_limit(at, limit);
                    bucket
                });
                let state = Limited {
                    bucket,
                    expiry: None,
                    follows_wants: mode == Mode::Optimistic,
                };
                keys.insert(key, state);
            }
            What::Admitted { key, amount, .. } => {
                let Some(state) = keys.get_mut(&key) else {
                    return red(event, "work before there is a limit");
                };
                let Some(bucket) = &mut state.bucket else {
                    continue;
                };
                if !bucket.take(at, amount) {
                    return red(
                        event,
                        format!("work above the limit of {} and its burst", bucket.limit),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// I6.
fn learning(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut resources = Resources::default();
    for event in events {
        if let What::ResourceLoaded {
            resource,
            complete: true,
            ..
        } = event.what
        {
            let has_learned = resources.last.get(&resource).is_some_and(|earlier| {
                let since = u128::from(event.at - earlier.started);
                since * FAST > u128::from(earlier.learning) * ONE
            });
            if !has_learned {
                return red(event, "complete before a learning mode was over");
            }
        }
        resources.follow(event, plan)?;
        let What::Granted {
            allocator,
            key,
            has,
            capacity,
            learning,
            ..
        } = event.what
        else {
            continue;
        };
        let resource = resources.of(event, allocator, key)?;
        let since = event.at - resource.started;
        let duration = resource.learning;
        if !learning {
            // The last instant of learning mode is included.
            if duration > 0 && u128::from(since) * FAST <= u128::from(duration) * ONE {
                return red(event, "learning mode ended too early");
            }
            continue;
        }
        if duration == 0 || !can_be_within(since, duration) {
            return red(event, "learning mode lasts too long");
        }
        let expected = has.unwrap_or(0);
        if capacity != expected {
            return red(
                event,
                format!("learning mode gives {expected}, what the client has"),
            );
        }
    }
    Ok(())
}
