//! The tree of allocators of a run: who asks whom, and which allocators do not
//! run (`docs/design/tree.md`).
//!
//! Allocator 0 is the root. The others are nodes: allocators for what is below
//! them, and clients of their parent.
//!
//! With a ring there are several roots, and [`ROOT`] stands for the one that owns the
//! resource in question by the list of whoever asks (`docs/design/ring.md`, "With a
//! tree").

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use moonpool_sim::RandomProvider;
use sonnette::NanosDuration;

use crate::event::{AllocatorId, ClientId, Key, Mode};
use crate::judge::slowest;
use crate::oracle::Rule;
use crate::script::{Change, Step};
use crate::workload::{Plan, PlannedResource, TenantWeights};

/// The allocator with a capacity of its own. As a parent in a [`TreePlan`] with a ring
/// it is any of the roots.
pub const ROOT: AllocatorId = 0;

/// The identifiers of the nodes at their parents start here. Those of the
/// machines are below.
const NODES: ClientId = 1_000;

const SECOND: u64 = 1_000_000_000;

/// The identifier of a node at its parent.
#[must_use]
pub fn as_client(node: AllocatorId) -> ClientId {
    NODES + node
}

/// The node that has this identifier at its parent, or `None` for a machine.
#[must_use]
pub fn node_of(client: ClientId) -> Option<AllocatorId> {
    client.checked_sub(NODES)
}

/// What `node` holds itself for the tenant and the resource of `key`.
pub(crate) fn own_entry(node: AllocatorId, key: Key) -> Key {
    let client = as_client(node);
    Key { client, ..key }
}

/// A time in which an allocator does not run, beside the faults.
#[derive(Clone, Copy, Debug)]
pub struct Outage {
    /// Which one.
    pub allocator: AllocatorId,
    /// Counted from the start of the run.
    pub from: NanosDuration,
    /// When a new process takes over.
    pub until: NanosDuration,
}

/// Who asks whom.
#[derive(Clone, Debug, Default)]
pub struct TreePlan {
    /// The parent of each node. An allocator that is not here is a root.
    pub parents: BTreeMap<AllocatorId, AllocatorId>,
    /// The allocator that each machine asks.
    pub servers: BTreeMap<ClientId, AllocatorId>,
    /// When allocators do not run.
    pub outages: Vec<Outage>,
}

impl TreePlan {
    /// Whether an allocator has a parent, and no capacity of its own.
    #[must_use]
    pub fn is_node(&self, allocator: AllocatorId) -> bool {
        self.parents.contains_key(&allocator)
    }

    /// The machines and the nodes that ask a root.
    pub(crate) fn below_roots(&self) -> impl Iterator<Item = ClientId> + '_ {
        let machines = self.servers.keys().copied();
        let all = machines.chain(self.parents.keys().copied().map(as_client));
        all.filter(|it| self.server_of(*it) == Some(ROOT))
    }

    /// How many nodes are between a machine or a node and the root.
    pub(crate) fn nodes_above(&self, client: ClientId) -> usize {
        self.above(client).filter(|it| *it != ROOT).count()
    }

    /// Whom a machine or a node asks.
    #[must_use]
    pub fn server_of(&self, client: ClientId) -> Option<AllocatorId> {
        match node_of(client) {
            Some(node) => self.parents.get(&node).copied(),
            None => self.servers.get(&client).copied(),
        }
    }

    /// The number of steps from an allocator to the root.
    #[must_use]
    pub fn level(&self, allocator: AllocatorId) -> u32 {
        self.above(as_client(allocator)).map(|_| 1).sum()
    }

    /// The allocators above a machine or a node, the nearest one first.
    pub fn above(&self, client: ClientId) -> impl Iterator<Item = AllocatorId> + '_ {
        let first = self.server_of(client);
        std::iter::successors(first, |it| self.server_of(as_client(*it)))
    }

    /// The number of steps from the farthest machine to the root.
    #[must_use]
    pub fn depth(&self) -> u32 {
        let depths = self.servers.values().map(|it| self.level(*it) + 1);
        depths.max().unwrap_or(1)
    }

    /// The nodes above the client of `key`, each with its entry at its parent.
    pub(crate) fn entries_above(&self, key: Key) -> impl Iterator<Item = (AllocatorId, Key)> + '_ {
        let nodes = self.above(key.client).filter(|it| *it != ROOT);
        nodes.map(move |node| (node, own_entry(node, key)))
    }

    /// Whether `client`, a machine or a node, is `node` or below it.
    pub(crate) fn is_below(&self, client: ClientId, node: AllocatorId) -> bool {
        client == as_client(node) || self.above(client).any(|it| it == node)
    }
}

/// Draws a tree of two or three levels. Most machines are below the lowest
/// nodes. A few ask a node in the middle or the root, because an allocator can
/// have both kinds of children (`design.md:214`).
///
/// The first `roots` of the allocators are roots.
pub(crate) fn draw(
    roots: AllocatorId,
    allocators: AllocatorId,
    clients: ClientId,
    random: &impl RandomProvider,
) -> TreePlan {
    let mut parents = BTreeMap::new();
    // The tree with one root, whose nodes start at 1.
    let nodes = allocators - roots;
    let number = |it: AllocatorId| if it == ROOT { ROOT } else { it + roots - 1 };
    let middle = if nodes >= 2 && random.random_bool(0.6) {
        random.random_range(1..nodes / 2 + 1)
    } else {
        0
    };
    for node in 1..=nodes {
        let parent = match node {
            _ if node <= middle => ROOT,
            // Each one in the middle has a leaf first.
            _ if node <= 2 * middle => node - middle,
            _ if middle > 0 => random.random_range(1..middle + 1),
            _ => ROOT,
        };
        parents.insert(number(node), number(parent));
    }
    let leaves: Vec<_> = (middle + 1..=nodes).collect();
    let servers = (0..clients).map(|client| {
        let place = usize::try_from(client).expect("a few clients");
        let server = match leaves.get(place) {
            // The first one always, so that the tree is as deep as it looks.
            Some(leaf) if client == 0 || random.random_bool(0.8) => *leaf,
            _ if random.random_bool(0.1) => random.random_range(0..nodes + 1),
            _ => leaves[random.random_range(0..leaves.len())],
        };
        (client, number(server))
    });
    TreePlan {
        servers: servers.collect(),
        parents,
        outages: Vec::new(),
    }
}

/// The shortest lease from `lease` on that leaves a machine some time when its
/// last refresh is due, for a request that is lost or late
/// (`docs/design/tree.md`, "How long is left for the clients"). In seconds.
pub(crate) fn long_enough(lease: u64, refresh: u64, depth: u32) -> u64 {
    const LEFT: u64 = 3_000;
    let left = |lease: u64| {
        (0..depth).try_fold(lease * 1_000, |left, level| {
            let refresh = ((refresh * 1_000) >> level).max(5_000);
            (left * 95 / 105).checked_sub(refresh)
        })
    };
    let mut leases = lease..;
    let long = leases.find(|lease| left(*lease).is_some_and(|left| left >= LEFT));
    long.expect("some lease is long enough")
}

/// One unit of Doorman's scenario. It has fractions, and sonnette has not.
const UNIT: u64 = 1_000;

/// How long Doorman's scenario lasts here: half an hour.
pub(crate) const SCENARIO: NanosDuration = NanosDuration::from_secs(1_800);

/// Doorman's scenario seven (`doc/design.md:783-799`;
/// `simulation/scenario_five.py`, `scenario_seven.py`): a root, three regions
/// with three datacenters each, and five machines in each one, which share a
/// capacity of 500. Each wants 15 at first, and moves it by up to 10 % every
/// 10 s.
///
/// With `mishaps`, one comes every minute: mostly somebody wants 100 more, and
/// else an allocator starts again, at once or after up to a minute. Without, it is
/// scenario five.
///
/// The refresh intervals are 20, 10 and 5 s, and not 8, 4 and 2 s, because a
/// client of sonnette waits 5 s at least.
pub(crate) fn scenario(mishaps: bool, random: &impl RandomProvider) -> Plan {
    let parents = (1..13).map(|node| (node, if node <= 3 { ROOT } else { (node - 4) / 3 + 1 }));
    let servers = (0..45).map(|client| (client, client / 5 + 4));
    let mut tree = TreePlan {
        parents: parents.collect(),
        servers: servers.collect(),
        outages: Vec::new(),
    };
    let resource = PlannedResource {
        rule: Rule::FairShare,
        capacity: 500 * UNIT,
        lease_length: NanosDuration::from_secs(60),
        refresh_interval: NanosDuration::from_secs(20),
    };
    let key = |client| Key {
        client,
        tenant: 0,
        resource: 0,
    };
    let demand: BTreeMap<_, _> = (0..45).map(|client| (key(client), 15 * UNIT)).collect();
    let mut wants = demand.clone();
    let mut script = Vec::new();
    let mut busy: BTreeSet<(AllocatorId, u64)> = BTreeSet::new();
    for at in (10..SCENARIO.0 / SECOND).step_by(10) {
        let mut changes = Vec::new();
        for (key, wants) in &mut wants {
            // From 90 % to 110 %.
            *wants = *wants * random.random_range(9_000..11_001) / 10_000;
            changes.push(Change::Wants(*key, *wants));
        }
        if mishaps && at % 60 == 0 {
            // The odds of the Python code.
            let what = random.random_range(0..15);
            if (1..11).contains(&what) {
                let client = random.random_range(0..45);
                let wants = wants.get_mut(&key(client)).expect("a client");
                *wants += 100 * UNIT;
                changes.push(Change::Wants(key(client), *wants));
            } else {
                let allocator = random.random_range(0..13);
                // An allocator sees it at its next tick, one second later at most.
                let down = if what == 0 {
                    2
                } else {
                    random.random_range(2..61)
                };
                if !busy.contains(&(allocator, at - 60)) {
                    busy.insert((allocator, at));
                    tree.outages.push(Outage {
                        allocator,
                        from: NanosDuration::from_secs(at),
                        until: NanosDuration::from_secs(at + down),
                    });
                }
            }
        }
        script.push(Step {
            at: NanosDuration::from_secs(at),
            done: None,
            changes,
        });
    }
    Plan {
        resources: BTreeMap::from([(0, resource)]),
        weights: TenantWeights(BTreeMap::from([(0, NonZeroU64::MIN)])),
        modes: (0..45).map(|it| (it, Mode::Pessimistic)).collect(),
        machines: BTreeMap::new(),
        demand,
        script,
        faults: std::time::Duration::ZERO,
        ring: None,
        storage: None,
        planted: None,
        tree: Some(tree),
    }
}

/// The longest time from the last change to fair shares, without messages: three
/// times the sum of the refresh intervals of all levels
/// (`docs/design/tree.md`, "How fast the shares converge").
#[must_use]
pub fn convergence(refresh: NanosDuration, depth: u32) -> u64 {
    let intervals = (0..depth).map(|level| slowest((refresh.0 >> level).max(5 * SECOND)));
    3 * intervals.sum::<u64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_lasts_through_all_levels() {
        // The table of the design: 26 s and 19 s are left of 60 s.
        assert_eq!(long_enough(60, 16, 2), 60);
        assert_eq!(long_enough(60, 16, 3), 60);
        // 60 s are not enough for 40, 20 and 10 s: 120 s are.
        assert!((61..120).contains(&long_enough(60, 40, 3)));
    }

    #[test]
    fn a_tree_knows_who_is_above_whom() {
        let tree = TreePlan {
            parents: BTreeMap::from([(1, 0), (2, 1)]),
            servers: BTreeMap::from([(0, 2), (1, 0)]),
            outages: Vec::new(),
        };
        assert_eq!(tree.depth(), 3);
        assert_eq!(tree.level(2), 2);
        assert_eq!(tree.above(0).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(tree.above(1).collect::<Vec<_>>(), [0]);
        assert!(tree.is_below(0, 1) && !tree.is_below(1, 1));
        assert!(tree.is_below(as_client(2), 1));
    }
}
