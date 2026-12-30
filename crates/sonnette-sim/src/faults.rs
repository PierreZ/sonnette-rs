//! Faults that are aimed at an allocator. Those of moonpool strike any
//! process, for a time that has nothing to do with a lease.

use std::ops::Range;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{FaultContext, FaultInjector, RandomProvider, RebootKind, SimulationResult};

use crate::event::{
    AllocatorId, Claim, ClientId, HEALED, LONG_SPLIT, NODE_CUT, Registry, SPLIT, What,
};
use crate::judge::slowest;
use crate::tree::{ROOT, TreePlan};
use crate::workload::Plan;
use crate::{allocator, client};

const SECOND: u64 = 1_000_000_000;

/// How long a process is down, in milliseconds.
const SHORT: Range<usize> = 100..2_000;
const LONG: Range<usize> = 5_000..20_000;
/// How long a process that stops cleanly has for it, in milliseconds.
const GRACE: Range<usize> = 100..2_000;

/// The longest lease of a plan, on the slowest clock.
fn longest_lease(plan: &Plan) -> u64 {
    let leases = plan.resources.values().map(|it| it.lease_length.0);
    slowest(leases.max().unwrap_or(0))
}

/// Waits for a time drawn from `range`. Returns false when the faults end
/// first.
async fn wait(ctx: &FaultContext, range: Range<u64>) -> SimulationResult<bool> {
    let time = Duration::from_nanos(ctx.random().random_range(range));
    moonpool_sim::select! {
        () = ctx.chaos_shutdown().cancelled() => Ok(false),
        slept = ctx.sleep(time) => slept.map(|()| true),
    }
}

/// Cuts an allocator off from some clients, or from all of them.
pub(crate) struct Splits {
    /// The part of the seeds that has them.
    pub(crate) chance: f64,
}

#[async_trait]
impl FaultInjector for Splits {
    fn name(&self) -> &'static str {
        "splits"
    }

    async fn inject(&mut self, ctx: &FaultContext) -> SimulationResult<()> {
        if !ctx.random().random_bool(self.chance) {
            return Ok(());
        }
        let (registry, plan) = Registry::wait(ctx.state(), ctx.time()).await?;
        let lease = longest_lease(&plan);
        while wait(ctx, SECOND..lease).await? {
            let allocators = ctx.ips_in_group(allocator::GROUP);
            let allocator = &allocators[ctx.random().random_range(0..allocators.len())];
            // In a tree a node is cut off from its parent, and everybody from who
            // asks them.
            let mut clients = match &plan.tree {
                Some(tree) => tree_neighbours(ctx, tree, allocator, &allocators),
                None => ctx.ips_in_group(client::GROUP),
            };
            if clients.is_empty() {
                continue;
            }
            let part = [0.3, 0.6, 1.0][ctx.random().random_range(0..3)];
            let one = ctx.random().random_range(0..clients.len());
            let one = clients.swap_remove(one);
            clients.retain(|_| ctx.random().random_bool(part));
            clients.push(one);
            for client in &clients {
                ctx.partition(allocator, client)?;
            }
            registry.record(What::Count(SPLIT));
            if clients.iter().any(|it| allocators.contains(it)) {
                registry.record(What::Count(NODE_CUT));
            }
            // Half of them last until every lease has expired.
            let is_long = ctx.random().random_bool(0.5);
            let time = if is_long {
                lease..lease * 3 / 2
            } else {
                SECOND / 2..20 * SECOND
            };
            // The end of the faults heals it too.
            let is_over = wait(ctx, time).await?;
            for client in &clients {
                ctx.heal_partition(allocator, client)?;
            }
            registry.record(What::Count(HEALED));
            if is_over && is_long {
                registry.record(What::Count(LONG_SPLIT));
            }
        }
        Ok(())
    }
}

/// The machines of those that talk to `allocator` in a tree: on half of the calls
/// only its parent, if it has one, and else all that is directly below. On a ring the
/// parent is one of the roots.
fn tree_neighbours(
    ctx: &FaultContext,
    tree: &TreePlan,
    allocator: &str,
    allocators: &[String],
) -> Vec<String> {
    let place = allocators.iter().position(|it| it == allocator);
    let id = place.expect("one of them") as AllocatorId;
    let address = |id: AllocatorId| {
        let place = usize::try_from(id).expect("a few allocators");
        allocators[place].clone()
    };
    if let Some(&parent) = tree.parents.get(&id)
        && ctx.random().random_bool(0.5)
    {
        let all = 0..allocators.len() as AllocatorId;
        let roots: Vec<_> = all.filter(|it| !tree.is_node(*it)).collect();
        return vec![address(if parent == ROOT {
            roots[ctx.random().random_range(0..roots.len())]
        } else {
            parent
        })];
    }
    let id = if tree.is_node(id) { id } else { ROOT };
    let machines = ctx.ips_in_group(client::GROUP);
    let own = (0..).zip(machines);
    let own = own.filter(|(client, _)| tree.server_of(*client) == Some(id));
    let nodes = tree.parents.iter().filter(|(_, parent)| **parent == id);
    let nodes = nodes.map(|(node, _)| address(*node));
    own.map(|(_, ip)| ip).chain(nodes).collect()
}

/// Restarts an allocator, often again while it is in learning mode, and
/// sometimes a client.
pub(crate) struct Crashes {
    /// The part of the seeds that has them.
    pub(crate) chance: f64,
}

#[async_trait]
impl FaultInjector for Crashes {
    fn name(&self) -> &'static str {
        "crashes"
    }

    async fn inject(&mut self, ctx: &FaultContext) -> SimulationResult<()> {
        if !ctx.random().random_bool(self.chance) {
            return Ok(());
        }
        let (registry, plan) = Registry::wait(ctx.state(), ctx.time()).await?;
        let lease = longest_lease(&plan);
        let mut gap = SECOND..2 * lease;
        while wait(ctx, gap.clone()).await? {
            let is_allocator = ctx.random().random_bool(0.6);
            let group = if is_allocator {
                allocator::GROUP
            } else {
                client::GROUP
            };
            let machines = ctx.ips_in_group(group);
            let machine = &machines[ctx.random().random_range(0..machines.len())];
            let kind = if ctx.random().random_bool(0.3) {
                RebootKind::Graceful
            } else {
                RebootKind::Crash
            };
            let down = if ctx.random().random_bool(0.3) {
                LONG
            } else {
                SHORT
            };
            ctx.reboot_with_delays(machine, kind, &down, &GRACE)?;
            // The next allocator believes in learning mode what it is told.
            if is_allocator && ctx.random().random_bool(0.4) {
                let clients = plan.modes.len() as ClientId;
                let capacities: Vec<_> = plan.resources.values().map(|it| it.capacity).collect();
                let capacity = capacities[ctx.random().random_range(0..capacities.len())];
                let liar = ctx.random().random_range(0..clients);
                registry.forge(liar, Claim::False(2 * capacity));
            }
            // Learning mode lasts one lease, and then two more settle.
            gap = if ctx.random().random_bool(0.4) {
                SECOND..lease / 2
            } else {
                SECOND..3 * lease
            };
        }
        Ok(())
    }
}
