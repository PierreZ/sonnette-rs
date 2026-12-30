//! T1, T3 and T4: the leases of a tree, and what is out above a capacity
//! (`docs/design/tree.md`). T2 is in the judge `books`.

use std::collections::{BTreeMap, BTreeSet};

use super::{Granted, Grants, Peak, Resources, red, slowest};
use crate::event::{AllocatorId, ClientId, Event, Key, ResourceId, What};
use crate::oracle::Rule;
use crate::tree::{ROOT, TreePlan, as_client, node_of, own_entry};
use crate::workload::Plan;

/// What a node holds for a tenant and a resource, on its own clock.
#[derive(Clone, Copy)]
struct Own {
    /// The last instant at which it is valid.
    end: u64,
    /// Of the grants that it had without a break, the one that ends last.
    last: Granted,
}

/// T1 and T3.
pub(super) fn above(events: &[Event], plan: &Plan) -> Result<(), String> {
    let Some(tree) = &plan.tree else {
        return Ok(());
    };
    let mut resources = Resources::default();
    let mut grants = Grants::default();
    let mut above = Above {
        tree,
        clocks: BTreeMap::new(),
        own: BTreeMap::new(),
        held: BTreeMap::new(),
        booked: BTreeSet::new(),
        booted: BTreeMap::new(),
        given_up: BTreeMap::new(),
    };
    for event in events {
        resources.follow(event, plan)?;
        grants.follow(event, &resources)?;
        above.follow(event, &grants)?;
    }
    Ok(())
}

struct Above<'a> {
    tree: &'a TreePlan,
    clocks: BTreeMap<ClientId, u64>,
    own: BTreeMap<Key, Own>,
    /// The grant that each machine uses.
    held: BTreeMap<Key, Granted>,
    /// The leases that each allocator counts. A late release can take a new lease
    /// from its books (OQ-S27), so those that were released stay here.
    booked: BTreeSet<(AllocatorId, Key)>,
    booted: BTreeMap<AllocatorId, u64>,
    /// When each root last gave up a resource, on a ring. As a restart.
    given_up: BTreeMap<(AllocatorId, ResourceId), u64>,
}

impl Above<'_> {
    fn follow(&mut self, event: &Event, grants: &Grants) -> Result<(), String> {
        match event.what {
            What::AllocatorBooted { allocator } => {
                self.booted.insert(allocator, event.at);
                self.booked.retain(|(it, _)| *it != allocator);
            }
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                let place = (allocator, resource);
                self.given_up.insert(place, event.at);
                self.booked.retain(|(by, key)| (*by, key.resource) != place);
            }
            What::ClientBooted { client } => {
                self.own.retain(|key, _| key.client != client);
                self.held.retain(|key, _| key.client != client);
            }
            What::Clock { client, now } => {
                self.clocks.insert(client, now);
            }
            What::LeaseDropped { key } => {
                self.own.remove(&key);
                self.held.remove(&key);
            }
            What::Freed {
                allocator,
                key,
                released: false,
                ..
            } => {
                self.booked.remove(&(allocator, key));
            }
            What::ResponseApplied {
                key,
                seq,
                capacity,
                expires_in,
            } => {
                let Some(granted) = grants.matching(key, seq, capacity).next() else {
                    return red(event, "nobody granted this lease");
                };
                if node_of(key.client).is_some() {
                    self.renew(event, key, *granted, expires_in)?;
                } else {
                    self.held.insert(key, *granted);
                }
            }
            What::Granted {
                allocator,
                key,
                lease_length,
                ..
            } => {
                self.booked.insert((allocator, key));
                if !self.tree.is_node(allocator) {
                    return Ok(());
                }
                let own = self.own.get(&own_entry(allocator, key));
                let now = self.clocks.get(&as_client(allocator)).copied();
                let left = own.zip(now).and_then(|(own, now)| own.end.checked_sub(now));
                let Some(left) = left else {
                    return red(event, "a grant of a node without a lease");
                };
                if lease_length > left {
                    let why = format!("the lease of the node ends after {left} ns, before this");
                    return red(event, why);
                }
            }
            What::Waited { allocator, key, .. } => {
                let own = self.own.get(&own_entry(allocator, key));
                let now = self.clocks.get(&as_client(allocator)).copied();
                if own.zip(now).is_some_and(|(own, now)| own.end > now) {
                    return red(event, "the node has a lease, and gives no grant");
                }
            }
            What::Admitted {
                key, leased: true, ..
            } => return self.is_counted(event, key),
            _ => {}
        }
        Ok(())
    }

    /// A node has a new lease. Its end never goes back (D24).
    fn renew(
        &mut self,
        event: &Event,
        key: Key,
        granted: Granted,
        expires_in: u64,
    ) -> Result<(), String> {
        let now = self.clocks.get(&key.client).copied().unwrap_or(0);
        let end = now + expires_in;
        let mut last = granted;
        if let Some(before) = self.own.get(&key).filter(|it| it.end >= now) {
            if end < before.end {
                return red(event, "the lease of a node ends before the one it replaces");
            }
            if before.last.end() > last.end() {
                last = before.last;
            }
        }
        self.own.insert(key, Own { end, last });
        Ok(())
    }

    /// While a machine uses a lease, each allocator above it counts the lease of
    /// the one below, as long as none of them started again.
    fn is_counted(&self, event: &Event, key: Key) -> Result<(), String> {
        let Some(granted) = self.held.get(&key) else {
            return red(event, "work on a lease that the client does not hold");
        };
        // Who granted it is the one that counts it, also when another root owns it now.
        let (mut key, mut lease) = (key, *granted);
        for place in self.tree.above(key.client) {
            let (server, since) = (lease.by, lease.at);
            let booted = self.booted.get(&server);
            let given_up = self.given_up.get(&(server, key.resource));
            if booted.max(given_up).is_some_and(|at| *at > since) {
                return Ok(());
            }
            if !self.booked.contains(&(server, key)) {
                let why = format!("allocator {server} does not count the lease of {key:?}");
                return red(event, why);
            }
            if place == ROOT {
                return Ok(());
            }
            key = own_entry(server, key);
            let Some(own) = self.own.get(&key) else {
                return red(event, format!("{key:?} has no lease any more"));
            };
            lease = own.last;
        }
        Ok(())
    }
}

/// What a node has given out to the children of one tenant, and what it has.
#[derive(Clone, Copy, Default)]
struct Out {
    capacity: u64,
    /// The last time that it went down, on the clock of the node.
    cut: u64,
    /// It has given out more than that.
    is_short: bool,
}

/// What the tree of a run shows that no judge refuses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeMeasures {
    /// The largest part of a capacity that the machines held, for a tree of two
    /// levels and for one of three.
    pub held: [Option<Peak>; 2],
    /// The most that one node had given out above what it had, next to the
    /// capacity at the root, one step below the root and two.
    pub shortfall: [Option<Peak>; 2],
    /// The longest time that it lasted, in nanoseconds of the clock of the node.
    pub longest: [Option<u64>; 2],
}

/// The larger part of a capacity.
pub(super) fn larger(one: Option<Peak>, other: Option<Peak>) -> Option<Peak> {
    let peaks = one.into_iter().chain(other);
    peaks.max_by(|a, b| {
        let left = a.held * u128::from(b.capacity);
        left.cmp(&(b.held * u128::from(a.capacity)))
    })
}

impl TreeMeasures {
    pub(super) fn or_worse(mut self, other: Self) -> Self {
        for place in 0..2 {
            self.held[place] = larger(self.held[place], other.held[place]);
            self.shortfall[place] = larger(self.shortfall[place], other.shortfall[place]);
            self.longest[place] = self.longest[place].max(other.longest[place]);
        }
        self
    }

    /// Measures the shortfall of a run.
    pub(super) fn of(events: &[Event], plan: &Plan) -> Self {
        let Some(tree) = &plan.tree else {
            return Self::default();
        };
        let mut shortfalls = Shortfalls::new(tree);
        for event in events {
            // What the judge refuses counts too.
            let _ = shortfalls.follow(event, plan);
        }
        shortfalls.measures
    }
}

/// T4: what a node has given out above its capacity.
pub(super) fn shortfall(events: &[Event], plan: &Plan) -> Result<(), String> {
    let Some(tree) = &plan.tree else {
        return Ok(());
    };
    let mut shortfalls = Shortfalls::new(tree);
    for event in events {
        shortfalls.follow(event, plan)?;
    }
    Ok(())
}

struct Shortfalls<'a> {
    tree: &'a TreePlan,
    resources: Resources,
    clocks: BTreeMap<ClientId, u64>,
    /// When each node started, on its clock.
    started: BTreeMap<AllocatorId, u64>,
    books: BTreeMap<(AllocatorId, Key), u64>,
    /// Those that the node decided since its capacity last went down, and after
    /// its learning mode.
    decided: BTreeSet<(AllocatorId, Key)>,
    out: BTreeMap<Key, Out>,
    /// The largest capacity that each resource had at the root.
    capacities: BTreeMap<ResourceId, u64>,
    /// The last lie of a client, for each resource: what it says is no mistake of
    /// a node.
    forged: BTreeMap<ResourceId, u64>,
    measures: TreeMeasures,
}

impl<'a> Shortfalls<'a> {
    fn new(tree: &'a TreePlan) -> Self {
        Self {
            tree,
            resources: Resources::default(),
            clocks: BTreeMap::new(),
            started: BTreeMap::new(),
            books: BTreeMap::new(),
            decided: BTreeSet::new(),
            out: BTreeMap::new(),
            capacities: BTreeMap::new(),
            forged: BTreeMap::new(),
            measures: TreeMeasures::default(),
        }
    }

    fn follow(&mut self, event: &Event, plan: &Plan) -> Result<(), String> {
        self.resources.follow(event, plan)?;
        match event.what {
            What::AllocatorBooted { allocator } => {
                self.books.retain(|(it, _), _| *it != allocator);
                self.decided.retain(|(it, _)| *it != allocator);
                self.started.remove(&allocator);
                self.out.retain(|key, _| key.client != as_client(allocator));
            }
            What::Clock { client, now } => {
                self.clocks.insert(client, now);
                if let Some(node) = node_of(client) {
                    self.started.entry(node).or_insert(now);
                }
            }
            What::ResourceConfigured {
                allocator,
                resource,
                capacity,
                ..
            } if !self.tree.is_node(allocator) => {
                let largest = self.capacities.entry(resource).or_default();
                *largest = capacity.max(*largest);
            }
            What::ClaimForged { key, .. } => {
                self.forged.insert(key.resource, event.at);
            }
            What::Freed {
                allocator,
                key,
                books,
                ..
            } => {
                self.books.remove(&(allocator, key));
                self.decided.remove(&(allocator, key));
                // A node that was frozen frees several at once, in as many events.
                let same = self.books.iter();
                let same =
                    same.filter(|((by, it), _)| (*by, it.resource) == (allocator, key.resource));
                let left: u128 = same.map(|(_, has)| u128::from(*has)).sum();
                if left > books {
                    return Ok(());
                }
                return self.look(event, plan, allocator, key);
            }
            What::Granted {
                allocator,
                key,
                capacity: has,
                learning,
                ..
            } => {
                self.books.insert((allocator, key), has);
                if learning {
                    self.decided.remove(&(allocator, key));
                } else {
                    self.decided.insert((allocator, key));
                }
                return self.look(event, plan, allocator, key);
            }
            What::Waited {
                allocator,
                key,
                booked: has,
                ..
            } => {
                self.decided.remove(&(allocator, key));
                self.books.insert((allocator, key), has);
                return self.look(event, plan, allocator, key);
            }
            What::ResponseApplied { key, capacity, .. } => {
                return self.renew(event, plan, key, capacity);
            }
            What::LeaseDropped { key } => return self.renew(event, plan, key, 0),
            _ => {}
        }
        Ok(())
    }

    fn renew(&mut self, event: &Event, plan: &Plan, key: Key, capacity: u64) -> Result<(), String> {
        let Some(node) = node_of(key.client) else {
            return Ok(());
        };
        let out = self.out.entry(key).or_default();
        if capacity < out.capacity {
            out.cut = self.clocks.get(&key.client).copied().unwrap_or(0);
            self.decided.retain(|(by, it)| {
                *by != node || (it.tenant, it.resource) != (key.tenant, key.resource)
            });
        }
        out.capacity = capacity;
        self.look(event, plan, node, key)
    }

    /// Compares what `node` has given out, for the tenant and the resource of
    /// `key`, with what it has.
    fn look(
        &mut self,
        event: &Event,
        plan: &Plan,
        node: AllocatorId,
        key: Key,
    ) -> Result<(), String> {
        let planned = plan.resources.get(&key.resource);
        let Some(configured) = self.resources.known.get(&(node, key.resource)) else {
            return Ok(());
        };
        let respects_capacity = planned.is_some_and(|it| Rule::respects_capacity(it.rule));
        if !self.tree.is_node(node) || !respects_capacity {
            return Ok(());
        }
        let now = self.clocks.get(&as_client(node)).copied().unwrap_or(0);
        let same = self.books.iter().filter(|((by, it), _)| {
            *by == node && (it.tenant, it.resource) == (key.tenant, key.resource)
        });
        let given: u128 = same.clone().map(|(_, has)| u128::from(*has)).sum();
        let all_asked = same.clone().all(|(it, _)| self.decided.contains(it));
        let out = self.out.entry(own_entry(node, key)).or_default();
        let amount = given.saturating_sub(out.capacity.into());
        let was_short = std::mem::replace(&mut out.is_short, amount > 0);
        let learned = self.started.get(&node).copied().unwrap_or(now) + configured.learning;
        let from = out.cut.max(learned);
        let place = usize::from(self.tree.level(node) > 1);
        // In learning mode a node gives back what it is told (OQ-S37).
        if was_short && now > learned {
            let lasts = Some(now - from);
            self.measures.longest[place] = self.measures.longest[place].max(lasts);
        }
        if amount == 0 {
            return Ok(());
        }
        if now > from + configured.lease_length {
            let why = format!(
                "node {node} still has {amount} out above its capacity, one lease after the cut"
            );
            return red(event, why);
        }
        if all_asked {
            let why = format!(
                "node {node} still has {amount} out above its capacity, and every child has asked since the cut"
            );
            return red(event, why);
        }
        let lied = self.forged.get(&key.resource);
        let is_forged =
            lied.is_some_and(|at| event.at <= at + slowest(4 * configured.lease_length));
        let capacity = self.capacities.get(&key.resource).copied().unwrap_or(0);
        if now > learned && !is_forged && capacity > 0 {
            let (held, capacity) = (amount, capacity);
            let new = Some(Peak { held, capacity });
            self.measures.shortfall[place] = larger(self.measures.shortfall[place], new);
        }
        Ok(())
    }
}
