//! O1 and O4: one owner for each resource, and lists that change
//! (`docs/design/ring.md`, "Two lists at once").
//!
//! In a tree the allocators of the ring are the roots, and its clients are the nodes
//! and the machines that ask them. Those below nodes have no list: for them there is
//! only the safe case ("With a tree").

use std::collections::{BTreeMap, BTreeSet};

use super::fair::{FLOOR, LATE, RETRY};
use super::stored::Stored;
use super::{FAST, ONE, SECOND, SLOW, red, slowest};
use crate::event::{AllocatorId, ClientId, Event, Key, Member, ResourceId, What};
use crate::ring::RingPlan;
use crate::script::Move;
use crate::tree::{ROOT, node_of};
use crate::workload::Plan;

/// Which list each process has. Without a ring, allocator 0 owns everything.
pub(super) struct Lists<'a> {
    ring: Option<&'a RingPlan>,
    newest: u64,
    /// The version that each process has, while it runs.
    seen: BTreeMap<Member, u64>,
    /// Since when all allocators that run have the newest list, or all clients.
    agreed: Option<u64>,
}

impl<'a> Lists<'a> {
    pub(super) fn new(plan: &'a Plan) -> Self {
        Self {
            ring: plan.ring.as_ref(),
            newest: 0,
            seen: BTreeMap::new(),
            agreed: None,
        }
    }

    /// Whether the event changed something here.
    pub(super) fn follow(&mut self, event: &Event) -> bool {
        match event.what {
            What::ListPublished { version } => {
                self.newest = version;
                self.agreed = None;
            }
            What::ListSeen { member, version } => {
                self.seen.insert(member, version);
            }
            What::AllocatorBooted { allocator } | What::AllocatorStopped { allocator } => {
                self.seen.remove(&Member::Allocator(allocator));
            }
            What::ClientBooted { client } | What::ClientStopped { client } => {
                self.seen.remove(&Member::Client(client));
            }
            _ => return false,
        }
        // One that has no list yet owns nothing, or asks nobody.
        let agree = self.clients_agree() || self.all_have_newest(Self::is_allocator);
        if !agree {
            self.agreed = None;
        } else if self.agreed.is_none() {
            self.agreed = Some(event.at);
        }
        true
    }

    fn is_allocator(member: &Member) -> bool {
        matches!(member, Member::Allocator(_))
    }

    fn all_have_newest(&self, which: impl Fn(&Member) -> bool) -> bool {
        let mut seen = self.seen.iter().filter(|(member, _)| which(member));
        seen.all(|(_, version)| *version == self.newest)
    }

    pub(super) fn clients_agree(&self) -> bool {
        self.all_have_newest(|member| !Self::is_allocator(member))
    }

    fn owner(&self, version: Option<u64>, resource: ResourceId) -> Option<AllocatorId> {
        let Some(ring) = self.ring else {
            return Some(0);
        };
        let version = version.filter(|version| *version > 0)?;
        ring.list(version).owners.get(&resource).copied()
    }

    /// The owner by the list that `member` has.
    pub(super) fn owner_by(&self, member: Member, resource: ResourceId) -> Option<AllocatorId> {
        self.owner(self.seen.get(&member).copied(), resource)
    }

    pub(super) fn newest_owner(&self, resource: ResourceId) -> Option<AllocatorId> {
        self.owner(Some(self.newest), resource)
    }
}

/// The longest time in which a resource had two owners.
///
/// An allocator counts when it owns the resource by its own list, and a client
/// thinks so too. The others do no harm.
pub(crate) fn two_owners(events: &[Event], plan: &Plan) -> Option<u64> {
    plan.ring.as_ref()?;
    let mut lists = Lists::new(plan);
    // Since when each resource has more than one.
    let mut since: BTreeMap<ResourceId, u64> = BTreeMap::new();
    let mut longest = None;
    for event in events {
        if !lists.follow(event) {
            continue;
        }
        for &resource in plan.resources.keys() {
            let of = |is_asked: bool| -> BTreeSet<_> {
                let members = lists.seen.keys();
                let members = members.filter(|it| Lists::is_allocator(it) != is_asked);
                let owners = members.filter_map(|member| {
                    let owner = lists.owner_by(*member, resource)?;
                    let is_owner = is_asked || *member == Member::Allocator(owner);
                    is_owner.then_some(owner)
                });
                owners.collect()
            };
            if of(false).intersection(&of(true)).count() > 1 {
                since.entry(resource).or_insert(event.at);
            } else if let Some(since) = since.remove(&resource) {
                longest = longest.max(Some(event.at - since));
            }
        }
    }
    longest
}

/// O1 and O4, but for the safe case.
pub(super) fn owner(events: &[Event], plan: &Plan) -> Result<(), String> {
    if plan.ring.is_none() {
        return Ok(());
    }
    let clients = plan.ring_clients();
    let mut lists = Lists::new(plan);
    // The highest version of each process, also before a restart.
    let mut highest: BTreeMap<Member, u64> = BTreeMap::new();
    // The list with which a client sent each request.
    let mut asked: BTreeMap<(ClientId, u64), Option<u64>> = BTreeMap::new();
    let mut granted: BTreeMap<(Key, u64), AllocatorId> = BTreeMap::new();
    // Who granted each lease, and the latest time at which it is in use.
    let mut held: BTreeMap<Key, (AllocatorId, u64)> = BTreeMap::new();
    let mut replaced = Replaced::default();
    let mut out_of_date = OutOfDate::default();
    for event in events {
        if let What::ListSeen { member, version } = event.what {
            let is_first = !lists.seen.contains_key(&member);
            let before = highest.insert(member, version).unwrap_or(0);
            if version > lists.newest || version < before || (version == before && !is_first) {
                return red(event, format!("a list after that of version {before}"));
            }
        }
        out_of_date.follow(event, &lists, plan)?;
        lists.follow(event);
        replaced.follow(event)?;
        match event.what {
            What::ClientBooted { client } | What::ClientStopped { client } => {
                held.retain(|key, _| key.client != client);
            }
            What::LeaseDropped { key } | What::ReleaseSent { key } | What::LeftSilently { key } => {
                held.remove(&key);
            }
            What::RequestSent { client, seq, .. } => {
                let version = lists.seen.get(&Member::Client(client)).copied();
                asked.insert((client, seq), version);
            }
            What::Granted {
                allocator,
                key,
                seq,
                ..
            } if !plan.is_node(allocator) => {
                let owner = lists.owner_by(Member::Allocator(allocator), key.resource);
                if owner != Some(allocator) {
                    return red(event, format!("a grant of what {owner:?} owns"));
                }
                let version = asked.get(&(key.client, seq)).copied().flatten();
                let owner = lists.owner(version, key.resource);
                if owner != Some(allocator) {
                    return red(event, format!("the client had to ask {owner:?}"));
                }
                granted.insert((key, seq), allocator);
            }
            What::ResponseApplied {
                key,
                seq,
                expires_in,
                ..
            } if clients.contains(&key.client) => {
                let by = granted.get(&(key, seq)).copied();
                let owner = lists.owner_by(Member::Client(key.client), key.resource);
                let Some(by) = by.filter(|_| by == owner) else {
                    return red(
                        event,
                        format!("a lease of {by:?}, and the owner is {owner:?}"),
                    );
                };
                held.insert(key, (by, event.at + slowest(expires_in)));
            }
            _ => {}
        }
        // The agreement counts for each resource from one lease later on.
        let Some(agreed) = lists.agreed else { continue };
        for (key, (by, until)) in &held {
            let Some(planned) = plan.resources.get(&key.resource) else {
                continue;
            };
            let is_old = lists.newest_owner(key.resource) != Some(*by);
            let is_over = event.at > agreed + slowest(planned.lease_length.0);
            // A frozen client drops its lease later, and does not use it.
            if is_old && is_over && event.at <= *until {
                return red(event, format!("{key:?} still has a lease of {by}"));
            }
        }
    }
    Ok(())
}

/// What each allocator has to start again, because it missed a list
/// (`docs/design/open-questions.md`, OQ-S71).
#[derive(Default)]
struct OutOfDate(BTreeSet<(AllocatorId, ResourceId)>);

impl OutOfDate {
    /// `lists` are those of before the event.
    fn follow(&mut self, event: &Event, lists: &Lists, plan: &Plan) -> Result<(), String> {
        match event.what {
            What::ListSeen {
                member: member @ Member::Allocator(allocator),
                version,
            } => {
                let seen = lists.seen.get(&member).copied();
                if seen.is_some_and(|seen| version > seen + 1) {
                    let owns = |version, it| lists.owner(version, it) == Some(allocator);
                    let all = plan.resources.keys().copied();
                    let kept = all.filter(|it| owns(seen, *it) && owns(Some(version), *it));
                    self.0.extend(kept.map(|it| (allocator, it)));
                }
            }
            What::AllocatorBooted { allocator } => self.0.retain(|it| it.0 != allocator),
            What::ResourceGivenUp {
                allocator,
                resource,
            }
            | What::ResourceLoaded {
                allocator,
                resource,
                ..
            } => _ = self.0.remove(&(allocator, resource)),
            What::Granted { allocator, key, .. } if self.0.contains(&(allocator, key.resource)) => {
                return red(event, "a grant from the books of before a missed list");
            }
            _ => {}
        }
        Ok(())
    }
}

/// With stored leases: a load takes over, and only with a list that is not older than
/// that of the last load (`docs/design/ring.md`, "With stored leases").
#[derive(Default)]
struct Replaced {
    stored: Stored,
    /// The version of the list of each owner.
    versions: BTreeMap<ResourceId, u64>,
    /// What each allocator decided after another one had loaded the resource, and
    /// has not answered.
    late: BTreeSet<(AllocatorId, ClientId, u64, ResourceId)>,
}

impl Replaced {
    fn follow(&mut self, event: &Event) -> Result<(), String> {
        self.stored.follow(event);
        match event.what {
            What::ResourceLoaded {
                allocator,
                resource,
                version,
                ..
            } if self.stored.holds(allocator, resource) => {
                let before = self.versions.insert(resource, version).unwrap_or(0);
                if version < before {
                    let why = format!("a load with an older list than that of version {before}");
                    return red(event, why);
                }
            }
            What::Granted {
                allocator,
                key,
                seq,
                ..
            } if self.stored.is_replaced(allocator, key.resource) => {
                self.late.insert((allocator, key.client, seq, key.resource));
            }
            What::ResponseSent {
                allocator,
                client,
                seq,
            } => {
                let first = (allocator, client, seq, 0);
                let last = (allocator, client, seq, ResourceId::MAX);
                if let Some((.., resource)) = self.late.range(first..=last).next() {
                    let why = format!("an answer for {resource}, which another one has loaded");
                    return red(event, why);
                }
            }
            What::ResponseWithheld {
                allocator,
                client,
                seq,
            } => {
                self.late
                    .retain(|it| (it.0, it.1, it.2) != (allocator, client, seq));
            }
            What::ResourceGivenUp {
                allocator,
                resource,
            } => self.late.retain(|it| (it.0, it.3) != (allocator, resource)),
            What::AllocatorStopped { allocator } => self.late.retain(|it| it.0 != allocator),
            _ => {}
        }
        Ok(())
    }
}

/// How long a list may take to all who need it, on the clock of the world, so
/// that moving a resource with this lease length and refresh interval does no
/// harm (`docs/design/ring.md`, "The safe case"). `is_late` is for a new owner
/// that does not run before it has the list.
///
/// With `nodes` of a tree between a client and the roots, it is the time after which
/// that one can lose its lease (the same file, "With a tree").
///
/// With stored leases the new owner has the resource when it has loaded it. Until
/// then it answers with no grant, also if it started late.
pub(crate) fn safe_spread(
    lease: u64,
    refresh: u64,
    is_late: bool,
    is_stored: bool,
    nodes: u32,
) -> u64 {
    let one = spread(lease, refresh, is_late, nodes);
    if is_late && is_stored {
        one.min(spread(lease, refresh, false, nodes))
    } else {
        one
    }
}

fn spread(lease: u64, refresh: u64, is_late: bool, nodes: u32) -> u64 {
    // What a client uses of a lease, less the age of the last one.
    let usable = u128::from(lease) * SLOW / FAST;
    let usable = u64::try_from(usable).expect("shorter than the lease");
    let left = usable.saturating_sub(refresh.max(FLOOR));
    // It asks once more after the node above it has renewed, before its own lease ends.
    let below = (0..nodes).fold(0, |below, _| {
        let longer = u128::from(FLOOR + below) * FAST / SLOW;
        u64::try_from(longer).expect("a few times the floor")
    });
    let left = left.saturating_sub(below);
    let local = if is_late {
        // It fails after the request timeout, and waits longer each time.
        let (mut asked, mut backoff) = (0, SECOND);
        let mut spread = 0;
        loop {
            let wait = FLOOR + backoff;
            if left < asked + wait {
                break spread;
            }
            spread = (left - wait).min(asked + wait);
            asked += wait;
            backoff = backoff * 13 / 10;
        }
    } else {
        // It gets an answer with no grant, just before the new owner has the list.
        // It still has the lease, so it waits for the interval of that one.
        left.saturating_sub(refresh.max(FLOOR))
    };
    let world = u128::from(local) * ONE / FAST;
    u64::try_from(world).expect("shorter than the lease")
}

/// How many nodes can be between a machine and the roots, and none.
const DEPTHS: usize = 3;

/// A resource that moved with one list, in a time in which nothing else
/// happened to it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moved {
    pub(crate) resource: ResourceId,
    /// From the first process that had the list to the last one that needed it.
    spread: u64,
    /// The longest one that is safe: that nothing is out twice, and for the leases of
    /// those that ask the roots. Then for the leases below one node, and below two.
    allowed: [u64; DEPTHS],
    /// The new owner did not run when the first process had the list.
    pub(crate) is_late: bool,
    /// The place in the stream at which more than the capacity was out, not
    /// counting shrink windows.
    twice: Option<usize>,
    /// The one at which a client lost its lease, by the nodes above it.
    lost: [Option<usize>; DEPTHS],
}

impl Moved {
    /// For those that ask the roots.
    pub(crate) fn is_safe(&self) -> bool {
        self.is_safe_below(0)
    }

    /// For those with so many nodes above them.
    pub(crate) fn is_safe_below(&self, nodes: usize) -> bool {
        self.spread <= self.allowed[nodes]
    }

    /// The same.
    pub(crate) fn went_well(&self, nodes: usize) -> bool {
        self.twice.is_none() && self.lost[nodes].is_none()
    }

    pub(crate) fn is_out_twice(&self) -> bool {
        self.twice.is_some()
    }

    /// The spread in thousandths of the safe one, if any is safe.
    pub(super) fn permille(&self, nodes: usize) -> Option<u64> {
        (self.spread * 1_000).checked_div(self.allowed[nodes])
    }
}

/// O4, the safe case.
pub(super) fn safe(events: &[Event], plan: &Plan) -> Result<(), String> {
    for one in moved(events, plan) {
        let why = [
            (0, one.twice, "is out twice"),
            (0, one.lost[0], "was lost by a client"),
            (1, one.lost[1], "was lost by a client of a node"),
            (2, one.lost[2], "was lost by a client below two nodes"),
        ];
        for (nodes, place, why) in why {
            // The storage has one owner at a time, whatever the lists say.
            let is_promised =
                one.is_safe_below(nodes) || (plan.storage.is_some() && why == "is out twice");
            let Some(place) = place.filter(|_| is_promised) else {
                continue;
            };
            let (resource, spread) = (one.resource, one.spread);
            let why = format!("resource {resource} {why}, and its list took {spread} ns");
            return red(&events[place], format!("{why} of {}", one.allowed[nodes]));
        }
    }
    Ok(())
}

/// Every move that [`safe`] can judge, also those of slow lists.
pub(crate) fn moved(events: &[Event], plan: &Plan) -> Vec<Moved> {
    let Some(ring) = &plan.ring else {
        return Vec::new();
    };
    let mut all = Vec::new();
    for (version, lists) in (2..).zip(ring.lists.windows(2)) {
        for &resource in plan.resources.keys() {
            let owners = [&lists[0], &lists[1]].map(|list| list.owners.get(&resource).copied());
            if let [Some(old), Some(new)] = owners
                && old != new
            {
                let is_known = lists[0].allocators.contains_key(&new);
                all.extend(one_move(
                    events,
                    plan,
                    version,
                    resource,
                    (old, new),
                    is_known,
                ));
            }
        }
    }
    all
}

/// `None` when something else happened close to the move: a judge could not say
/// whose fault it is.
fn one_move(
    events: &[Event],
    plan: &Plan,
    version: u64,
    resource: ResourceId,
    (old, new): (AllocatorId, AllocatorId),
    is_known: bool,
) -> Option<Moved> {
    let planned = plan.resources.get(&resource)?;
    if !planned.rule.respects_capacity() {
        return None;
    }
    let is_this =
        |event: &Event| matches!(event.what, What::ListSeen { version: it, .. } if it == version);
    let first = events.iter().position(is_this)?;
    let start = events[first].at;
    let mut starts = events[..first]
        .iter()
        .rev()
        .filter_map(|event| match event.what {
            What::AllocatorBooted { allocator } if allocator == new => Some(true),
            What::AllocatorStopped { allocator } if allocator == new => Some(false),
            _ => None,
        });
    let is_late = !starts.next().unwrap_or(false);
    // Clients that asked it before can be waiting after many failures.
    if is_late && is_known {
        return None;
    }

    // Whether the event at this place is something else.
    let disturbs = |place: usize| match events[place].what {
        What::ListPublished { version: it } | What::ListSeen { version: it, .. } => it != version,
        // The new owner may start with the list.
        What::AllocatorBooted { allocator } => {
            allocator == old || (allocator == new && !(is_late && place >= first))
        }
        What::AllocatorStopped { allocator } => allocator == old || allocator == new,
        What::ClientBooted { .. }
        | What::ClientStopped { .. }
        | What::ClaimForged { .. }
        // Its release can arrive after its new request (OQ-S27).
        | What::Moved(Move::ComeBack)
        | What::FaultsEnded => true,
        // The first configuration of a new owner comes with the resource. If the capacity
        // changed since the last one, nobody owned it when that happened, and what is
        // out is from before (I1, after the capacity went down).
        What::ResourceConfigured {
            resource: it,
            allocator,
            capacity,
            ..
        } => {
            let same_capacity = plan.is_node(allocator)
                || capacity_before(&events[..place], plan, resource)
                    .is_none_or(|before| before == capacity);
            let gained = What::ResourceGained {
                allocator,
                resource,
            };
            let is_first = place > 0
                && match events[place - 1].what {
                    What::ResourceLoaded {
                        allocator: by,
                        resource: of,
                        ..
                    } => (by, of) == (allocator, resource),
                    before => before == gained,
                };
            it == resource && !(is_first && same_capacity)
        }
        _ => false,
    };
    let quiet = slowest((3 * planned.lease_length.0).max(RETRY));
    let before = (0..first).rev().find(|place| disturbs(*place));
    if before.is_some_and(|place| events[place].at + quiet > start) {
        return None;
    }
    // Or some of them jump over a list, and this is the end of another move.
    let mut lists = Lists::new(plan);
    events[..first]
        .iter()
        .for_each(|event| _ = lists.follow(event));
    let mut clients = plan.ring_clients().into_iter().map(Member::Client);
    let is_ready = |member| lists.seen.get(&member) == Some(&(version - 1));
    let is_new_ready = is_late || is_ready(Member::Allocator(new));
    if !clients.all(is_ready) || !is_ready(Member::Allocator(old)) || !is_new_ready {
        return None;
    }
    // Messages can be lost, and processes frozen.
    let has_faults = !plan.faults.is_zero()
        && !events[..first]
            .iter()
            .any(|event| event.what == What::FaultsEnded);
    if has_faults {
        return None;
    }
    let end = (first..events.len()).find(|place| disturbs(*place));
    let end = end.unwrap_or(events.len());

    let is_stored = plan.storage.is_some();
    let spread = spread_of(&events[first..end], plan, resource, new);
    let (lease, refresh) = (planned.lease_length.0, planned.refresh_interval.0);
    let (twice, lost) = harm(&events[..end], plan, first, resource);
    let allowed = |nodes: u32| {
        // For the messages of each level.
        let margin = 2 * LATE * u64::from(nodes + 1);
        safe_spread(lease, refresh, is_late, is_stored, nodes).saturating_sub(margin)
    };
    Some(Moved {
        resource,
        // The end came first: it took longer than that.
        spread: spread?,
        allowed: [allowed(0), allowed(1), allowed(2)],
        is_late,
        twice,
        lost,
    })
}

/// The capacity with which an owner last configured `resource`.
fn capacity_before(events: &[Event], plan: &Plan, resource: ResourceId) -> Option<u64> {
    events.iter().rev().find_map(|event| match event.what {
        What::ResourceConfigured {
            allocator,
            resource: it,
            capacity,
            ..
        } if it == resource && !plan.is_node(allocator) => Some(capacity),
        _ => None,
    })
}

/// How long a list took from the first of `events` to the last process that needed
/// it, or `None` if they end before.
///
/// Everybody but the old owner needs it: without a client that asks, what it thinks
/// does not matter.
fn spread_of(events: &[Event], plan: &Plan, resource: ResourceId, new: AllocatorId) -> Option<u64> {
    let clients = plan.ring_clients().into_iter();
    let mut waiting: BTreeSet<_> = clients.map(Member::Client).collect();
    waiting.insert(Member::Allocator(new));
    for event in events {
        let ready = match event.what {
            // With a storage it owns the resource only once it has loaded it.
            What::ListSeen { member, .. }
                if plan.storage.is_some() && member == Member::Allocator(new) =>
            {
                continue;
            }
            What::ListSeen { member, .. } => member,
            What::ResourceLoaded {
                allocator,
                resource: of,
                ..
            } if of == resource => Member::Allocator(allocator),
            _ => continue,
        };
        waiting.remove(&ready);
        if waiting.is_empty() {
            return Some(event.at - events[0].at);
        }
    }
    None
}

/// Where the capacity was out twice, and where a client lost its lease, from
/// `first` on.
fn harm(
    events: &[Event],
    plan: &Plan,
    first: usize,
    resource: ResourceId,
) -> (Option<usize>, [Option<usize>; DEPTHS]) {
    let mut out = Out::new(resource, plan);
    let (mut twice, mut lost) = (None, [None; DEPTHS]);
    // The machines that have used it since before the list. A node lets the lease of
    // an entry end that nobody below uses.
    let mut used: BTreeSet<Key> = BTreeSet::new();
    for (place, event) in events.iter().enumerate() {
        out.follow(event);
        match event.what {
            What::DemandSeen { key, .. } if place < first && key.resource == resource => {
                used.insert(key);
            }
            What::ReleaseSent { key } | What::LeftSilently { key } => _ = used.remove(&key),
            What::ClientBooted { client } => used.retain(|key| key.client != client),
            _ => {}
        }
        if place < first {
            continue;
        }
        if out.capacity.is_some_and(|it| out.sum() > u128::from(it)) {
            twice = twice.or(Some(place));
        }
        if let What::LeaseDropped { key } = event.what
            && key.resource == resource
            && is_used(plan, &used, key)
        {
            let nodes = plan
                .tree
                .as_ref()
                .map_or(0, |it| it.nodes_above(key.client));
            lost[nodes] = lost[nodes].or(Some(place));
        }
    }
    (twice, lost)
}

/// Whether the lease of a machine is one of `used`, or that of a node has one of them
/// below it.
fn is_used(plan: &Plan, used: &BTreeSet<Key>, key: Key) -> bool {
    match (node_of(key.client), &plan.tree) {
        (Some(node), Some(tree)) => used
            .iter()
            .any(|it| it.tenant == key.tenant && tree.is_below(it.client, node)),
        _ => used.contains(&key),
    }
}

/// What is out of a resource, without the shrink windows (I3). In a tree: what the
/// roots have given out, and T1 and T2 are about the rest.
struct Out<'a> {
    plan: &'a Plan,
    resource: ResourceId,
    capacity: Option<u64>,
    held: BTreeMap<Key, u64>,
    /// What the last allocator that decided gave each client. Learning mode does
    /// not decide: a client that did not hear that it was lowered gets the old
    /// capacity back, and its shrink window goes on.
    decided: BTreeMap<Key, u64>,
    /// The leases of a load that is not over.
    loading: BTreeMap<Key, u64>,
    stored: Stored,
}

impl<'a> Out<'a> {
    fn new(resource: ResourceId, plan: &'a Plan) -> Self {
        Self {
            plan,
            resource,
            capacity: None,
            held: BTreeMap::new(),
            decided: BTreeMap::new(),
            loading: BTreeMap::new(),
            stored: Stored::default(),
        }
    }

    fn follow(&mut self, event: &Event) {
        self.stored.follow(event);
        match event.what {
            // What the earlier owner decided and did not save is forgotten.
            What::ResourceLoaded {
                allocator,
                resource,
                ..
            } if resource == self.resource => {
                let loaded = std::mem::take(&mut self.loading);
                if self.stored.holds(allocator, resource) {
                    self.decided = loaded;
                }
            }
            What::LeaseLoaded { key, capacity, .. } if key.resource == self.resource => {
                self.loading.insert(key, capacity);
            }
            What::ResourceConfigured {
                allocator,
                resource,
                capacity,
                ..
            } if resource == self.resource && !self.plan.is_node(allocator) => {
                self.capacity = Some(capacity);
            }
            What::ClientBooted { client } => self.held.retain(|key, _| key.client != client),
            What::Granted {
                allocator,
                key,
                capacity,
                learning,
                ..
            } if key.resource == self.resource
                && !self.plan.is_node(allocator)
                && !self.stored.is_replaced(allocator, self.resource) =>
            {
                let before = self.decided.get(&key).copied();
                let decided = match before {
                    Some(before) if learning => before.min(capacity),
                    _ => capacity,
                };
                self.decided.insert(key, decided);
            }
            What::ResponseApplied { key, capacity, .. }
                if key.resource == self.resource && self.is_asked_by(key.client) =>
            {
                self.held.insert(key, capacity);
            }
            What::LeaseDropped { key } | What::ReleaseSent { key } | What::LeftSilently { key } => {
                self.held.remove(&key);
            }
            _ => {}
        }
    }

    /// Whether this one asks a root.
    fn is_asked_by(&self, client: ClientId) -> bool {
        let tree = self.plan.tree.as_ref();
        tree.is_none_or(|tree| tree.server_of(client) == Some(ROOT))
    }

    fn sum(&self) -> u128 {
        let held = self.held.iter();
        let held = held.map(|(key, held)| self.decided.get(key).copied().unwrap_or(0).min(*held));
        held.map(u128::from).sum()
    }
}
