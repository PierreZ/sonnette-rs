//! The lists of allocators of a run: who is in each one, when it reaches each
//! process, and which allocators do not run (`docs/design/ring.md`, "The
//! list").
//!
//! It is the program around the library: sonnette has no membership of its own
//! (`docs/design/deviations.md`, D12).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

use moonpool_sim::RandomProvider;
use sonnette::{NanosDuration, Ring};

use crate::event::{AllocatorId, ClientId, Member, ResourceId};
use crate::judge::{RETRY, safe_spread, slowest};
use crate::oracle::ring::owner;
use crate::quotas::Placed;
use crate::script::{Change, Step, UNKNOWN};
use crate::workload::Plan;

const SECOND: u64 = 1_000_000_000;

/// A process looks for a new list from time to time: an allocator once per
/// second, and a client twice.
const LOOK: u64 = 1_200_000_000;

/// One list of allocators.
#[derive(Clone, Debug)]
pub struct PlannedList {
    /// The allocators, with their weights.
    pub allocators: BTreeMap<AllocatorId, u16>,
    /// Who owns each resource, by the oracle.
    pub owners: BTreeMap<ResourceId, AllocatorId>,
    /// How long the list takes to each process. It never reaches one that is
    /// not here, unless that one starts later.
    pub reach: BTreeMap<Member, NanosDuration>,
}

/// A time in which an allocator does not run.
#[derive(Clone, Copy, Debug)]
pub struct Off {
    /// Which one.
    pub allocator: AllocatorId,
    /// Counted from the start of the run.
    pub from: NanosDuration,
    /// It starts when the list of this version reaches it, if ever.
    pub until: Option<u64>,
}

/// The ring of a run.
#[derive(Clone, Debug)]
pub struct RingPlan {
    /// The ring key of each resource, the one that no allocator knows included.
    /// It is the same for a whole group.
    pub keys: BTreeMap<ResourceId, u64>,
    /// The lists. The version of the first one is 1.
    pub lists: Vec<PlannedList>,
    /// When allocators do not run, beside the faults.
    pub off: Vec<Off>,
}

impl RingPlan {
    /// The list of a version.
    ///
    /// # Panics
    ///
    /// When there is no such list.
    #[must_use]
    pub fn list(&self, version: u64) -> &PlannedList {
        let place = usize::try_from(version - 1).expect("a few lists");
        &self.lists[place]
    }

    /// The same list for the library.
    pub(crate) fn ring(&self, version: u64) -> Ring<AllocatorId> {
        self.ring_as(version, version)
    }

    /// The list of a version, under the number of another one.
    pub(crate) fn ring_as(&self, version: u64, number: u64) -> Ring<AllocatorId> {
        let allocators = self.list(version).allocators.iter();
        let weight = |weight: &u16| NonZeroU16::new(*weight).expect("above zero");
        Ring::new(number, allocators.map(|(it, one)| (*it, weight(one))))
    }

    /// `resource` with its key. One that nobody uses has a key of its own.
    pub(crate) fn placed(&self, resource: ResourceId) -> Placed {
        let key = self.keys.get(&resource).copied().unwrap_or(resource);
        Placed { resource, key }
    }
}

/// Draws the first list and one to three later ones, and adds the moments at
/// which they are published to the script of `plan`.
pub(crate) fn draw(plan: &mut Plan, allocators: AllocatorId, random: &impl RandomProvider) {
    let group = plan.group();
    let of_group: u64 = random.random_range(0..u64::MAX);
    let all = plan.resources.keys().copied().chain([UNKNOWN]);
    let keys = all.map(|resource| {
        let own = random.random_range(0..u64::MAX);
        let is_grouped = group.contains(&resource);
        (resource, if is_grouped { of_group } else { own })
    });
    let mut draw = Draw {
        random,
        clients: plan.ring_clients(),
        known: (0..allocators).collect(),
        plan: RingPlan {
            keys: keys.collect(),
            lists: Vec::new(),
            off: Vec::new(),
        },
    };
    let mut first: BTreeMap<_, _> = (0..allocators)
        .filter(|_| random.random_bool(0.6))
        .map(|allocator| (allocator, 1))
        .collect();
    if first.is_empty() {
        first.insert(0, 1);
    }
    for allocator in (0..allocators).filter(|it| !first.contains_key(it)) {
        if random.random_bool(0.6) {
            draw.plan.off.push(Off {
                allocator,
                from: NanosDuration(0),
                until: None,
            });
        }
    }
    let reach = draw.members().map(|member| (member, NanosDuration(0)));
    let list = draw.list(first, reach.collect());
    draw.plan.lists.push(list);

    let leases = plan.resources.values().map(|it| it.lease_length.0);
    let lease = leases.max().unwrap_or(0);
    // Every resource is settled again, and no client waits after a failure.
    let calm = slowest((3 * lease).max(RETRY)) + 2 * SECOND;
    let mut now = 0;
    let mut steps = Vec::new();
    let mut left = random.random_range(1..4);
    while left > 0 {
        left -= 1;
        now += if random.random_bool(0.35) {
            random.random_range(0..lease)
        } else {
            calm + random.random_range(0..lease / 2)
        };
        let before = draw.plan.lists.len();
        let (list, slowest) = draw.next(plan, now, lease, None);
        draw.plan.lists.push(list);
        // Sometimes what has moved comes back, and its owner never heard that it was
        // away: the case of OQ-S71.
        if left > 0 && random.random_bool(0.5) {
            draw.nobody_tells_the_old_owners(plan);
            steps.push(publish(now));
            // Long enough for the other one to have learned and granted, on most.
            now += slowest + random.random_range(lease / 2..2 * lease);
            let first = draw.plan.lists[before - 1].allocators.clone();
            let (list, _) = draw.next(plan, now, lease, Some(first));
            draw.plan.lists.push(list);
            steps.push(publish(now));
            break;
        }
        steps.push(publish(now));
        // The next one often comes before everybody has this one.
        if random.random_bool(0.7) {
            now += slowest;
        }
    }
    plan.script.extend(steps);
    plan.script.sort_by_key(|step| step.at);
    plan.ring = Some(draw.plan);
}

fn publish(now: u64) -> Step {
    Step {
        at: NanosDuration(now),
        done: None,
        changes: vec![Change::List],
    }
}

struct Draw<'a, R> {
    random: &'a R,
    /// Those that ask the allocators of the ring.
    clients: BTreeSet<ClientId>,
    known: BTreeSet<AllocatorId>,
    plan: RingPlan,
}

impl<R: RandomProvider> Draw<'_, R> {
    fn members(&self) -> impl Iterator<Item = Member> + use<R> {
        let allocators = self.known.clone().into_iter().map(Member::Allocator);
        allocators.chain(self.clients.clone().into_iter().map(Member::Client))
    }

    fn one_of(&self, all: &[AllocatorId]) -> Option<AllocatorId> {
        (!all.is_empty()).then(|| all[self.random.random_range(0..all.len())])
    }

    fn list(
        &self,
        allocators: BTreeMap<AllocatorId, u16>,
        reach: BTreeMap<Member, NanosDuration>,
    ) -> PlannedList {
        let keys = self.plan.keys.iter();
        let owners = keys.filter_map(|(it, key)| Some((*it, owner(&allocators, *key)?)));
        PlannedList {
            owners: owners.collect(),
            allocators,
            reach,
        }
    }

    /// An allocator joins, leaves, does both, or has a new weight, by `what`:
    /// a number under 12.
    fn change(&self, before: &BTreeMap<AllocatorId, u16>, what: u8) -> BTreeMap<AllocatorId, u16> {
        let mut after = before.clone();
        let outside = self.known.iter().copied();
        let outside: Vec<_> = outside.filter(|it| !before.contains_key(it)).collect();
        let inside: Vec<_> = before.keys().copied().collect();
        if what < 6
            && let Some(joins) = self.one_of(&outside)
        {
            after.insert(joins, self.random.random_range(1..3));
        }
        if (4..9).contains(&what)
            && let Some(leaves) = self.one_of(&inside)
            && after.len() > 1
        {
            after.remove(&leaves);
        }
        if what >= 9
            && let Some(allocator) = self.one_of(&inside)
        {
            after.insert(allocator, self.random.random_range(1..6));
        }
        after
    }

    /// The last list does not reach the allocators that lose a resource by it. They
    /// run on.
    fn nobody_tells_the_old_owners(&mut self, plan: &Plan) {
        let last = self.plan.lists.len() - 1;
        let [before, after] = &mut self.plan.lists[last - 1..] else {
            unreachable!("two lists");
        };
        for resource in plan.resources.keys() {
            let old = before.owners[resource];
            if after.owners[resource] != old {
                after.reach.remove(&Member::Allocator(old));
                self.plan.off.retain(|off| {
                    off.allocator != old || off.until.is_some() || off.from == NanosDuration(0)
                });
            }
        }
    }

    /// The list that comes after the last one, at `now`, and the longest time
    /// that it takes to a process. With these `allocators`, or some that it draws.
    fn next(
        &mut self,
        plan: &Plan,
        now: u64,
        lease: u64,
        allocators: Option<BTreeMap<AllocatorId, u16>>,
    ) -> (PlannedList, u64) {
        let version = self.plan.lists.len() as u64 + 1;
        let before = self.plan.list(version - 1).clone();
        // Mostly one that moves something, or there is little to see.
        let is_moving = |list: &PlannedList| {
            let mut owners = plan.resources.keys();
            owners.any(|it| list.owners[it] != before.owners[it])
        };
        let change = |what| self.list(self.change(&before.allocators, what), BTreeMap::new());
        let mut what = self.random.random_range(0..12);
        let is_drawn = allocators.is_none();
        let mut list = match allocators {
            Some(allocators) => self.list(allocators, BTreeMap::new()),
            None => change(what),
        };
        for attempt in 0..16 {
            if !is_drawn || is_moving(&list) {
                break;
            }
            // The kind of change that was drawn first has the most chances.
            if attempt >= 6 {
                what = self.random.random_range(0..12);
            }
            list = change(what);
        }

        let is_new = |it: &AllocatorId| !before.allocators.contains_key(it);
        let joins: Vec<_> = list.allocators.keys().copied().filter(is_new).collect();
        let is_gone = |it: &AllocatorId| !list.allocators.contains_key(it);
        let leaves: Vec<_> = before.allocators.keys().copied().filter(is_gone).collect();
        let mut is_late = false;
        for off in &mut self.plan.off {
            if off.until.is_none() && joins.contains(&off.allocator) {
                off.until = Some(version);
                is_late = true;
            }
        }

        // Half of the lists travel as fast as the design asks for, on every
        // resource. The others take up to two leases.
        // With a tree, some are safe for the machines at the bottom too, and some only
        // for those that ask the ring.
        let deepest = plan.tree.as_ref().map_or(0, |tree| tree.depth() - 1);
        let nodes = if deepest > 0 && self.random.random_bool(0.7) {
            deepest
        } else {
            0
        };
        let safe = plan.resources.values().map(|it| {
            let (lease, refresh) = (it.lease_length.0, it.refresh_interval.0);
            safe_spread(lease, refresh, is_late, plan.storage.is_some(), nodes)
        });
        let safe = safe.min().unwrap_or(0).saturating_sub(LOOK).max(1);
        let slowest = match self.random.random_range(0..10) {
            0..2 => safe,
            // Rare enough already.
            2..5 if is_late => safe,
            2..5 => self.random.random_range(0..safe),
            5..8 => self.random.random_range(0..lease),
            _ => self.random.random_range(lease..2 * lease),
        };
        let members: Vec<_> = self.members().collect();
        let first = self.random.random_range(0..members.len());
        // The worst for a client that has the list early: the new owner answers,
        // and does not know yet that it is the owner.
        let mut moves = list.owners.iter();
        let moves = moves.find(|(it, owner)| before.owners.get(it) != Some(*owner));
        let new = moves.map(|(_, owner)| Member::Allocator(*owner));
        let latest = match members.iter().position(|it| Some(*it) == new) {
            Some(new) if self.random.random_bool(0.5) => new,
            _ => self.random.random_range(0..members.len()),
        };
        for (place, member) in members.into_iter().enumerate() {
            let delay = match place {
                _ if place == first => 0,
                _ if place == latest => slowest,
                _ => self.random.random_range(0..slowest + 1),
            };
            list.reach.insert(member, NanosDuration(delay));
        }
        for allocator in leaves {
            match self.random.random_range(0..10) {
                // It is out of the list because it does not run any more.
                0..3 => self.plan.off.push(Off {
                    allocator,
                    from: NanosDuration(
                        now.saturating_sub(self.random.random_range(SECOND..30 * SECOND)),
                    ),
                    until: None,
                }),
                // Cut off from the program, and not from its clients.
                3..7 => _ = list.reach.remove(&Member::Allocator(allocator)),
                _ => {}
            }
        }
        (list, slowest)
    }
}

/// The last moment at which a list reaches a process, from the start of the
/// run.
pub(crate) fn last_list(plan: &Plan) -> Option<NanosDuration> {
    let ring = plan.ring.as_ref()?;
    let mut versions = ring.lists.iter().skip(1);
    let mut last = 0;
    for step in &plan.script {
        for change in &step.changes {
            if let Change::List = change {
                let reach = versions.next()?.reach.values();
                let slowest = reach.map(|delay| delay.0).max().unwrap_or(0);
                last = last.max(step.at.0 + slowest);
            }
        }
    }
    Some(NanosDuration(last))
}
